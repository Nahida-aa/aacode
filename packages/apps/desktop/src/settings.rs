//! 设置窗口的宿主状态：窗口 id、焦点、拖拽、主题与窗口按钮布局的写回。
//!
//! 主题与 button_layout 的唯一来源分别是 [`ThemeSettings`](crate::theme::ThemeSettings)
//! 和 [`Chrome::button_layout`](crate::chrome::Chrome)。设置界面只读它们、只发消息，
//! 不再各存一份。

use iced::widget::Widget;
use iced::{Task, window};

use crate::app::{App, Message as AppMessage};
use crate::chrome::{self, button_layout_from_setting};
use crate::settings_ui::{self, Message, SettingsUi};

/// 应用状态：设置窗口。
#[derive(Debug)]
pub struct SettingsState {
    pub ui: SettingsUi,
    /// 独立设置窗口（None = 没开）。
    pub window: Option<window::Id>,
    pub focused: bool,
    /// 标题栏按下后等首次移动才 drag（同主窗口逻辑）。
    pub pending_drag: bool,
    /// 设置窗口内最后的指针位置（给 Theme Mode 菜单定位）。
    pub cursor: Option<iced::Point>,
}

impl SettingsState {
    pub fn new(button_layout_value: String, proxy_value: String) -> Self {
        Self {
            ui: SettingsUi::new(button_layout_value, proxy_value),
            window: None,
            focused: true,
            pending_drag: false,
            cursor: None,
        }
    }
}

/// 设置窗口用系统标题栏、居中、固定初始尺寸（对应 Zed 的独立 Settings 窗口）。
pub fn settings_window_settings() -> window::Settings {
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
fn activate_window(id: window::Id) -> Task<AppMessage> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        window::request_user_attention(id, Some(window::UserAttention::Informational))
    } else {
        window::gain_focus(id)
    }
}

impl App {
    /// 主题名选择器菜单（Zed `theme_picker`：列出内置主题，当前项打勾）。
    fn theme_names_menu(
        &self,
        position: iced::Point,
        current: &str,
        message: fn(String) -> Message,
    ) -> aa_ui_iced::ContextMenu<Message> {
        let mut menu = aa_ui_iced::ContextMenu::new(position);
        for name in settings_ui::THEMES {
            menu = menu.entry(
                aa_ui_iced::ContextMenuEntry::new(name)
                    .selected(name == current)
                    .on_press(message(name.to_owned())),
            );
        }
        menu
    }

    pub(crate) fn update_settings(&mut self, message: Message) -> Task<AppMessage> {
        match message {
            Message::Open => {
                // 打开时刷新一次「谁连过」：server 侧随时可能新增配对。
                self.refresh_clients();
                if let Some(id) = self.settings.window {
                    // Zed 这里会 `existing_window.update(... activate_window())`；
                    // iced 的等价物是本文件的 `activate_window`。
                    return activate_window(id);
                }
                let (id, task) = window::open(settings_window_settings());
                self.settings.window = Some(id);
                task.map(AppMessage::SettingsWindowOpened)
            }
            Message::SelectCategory(category) => {
                if category == settings_ui::Category::Connections {
                    self.refresh_clients();
                }
                self.settings.ui.select_root(category);
                Task::none()
            }
            Message::SelectSection(category, index) => {
                if category == settings_ui::Category::Connections {
                    self.refresh_clients();
                }
                self.settings.ui.select_section(category, index);
                Task::none()
            }
            Message::ToggleCategory(category) => {
                self.settings.ui.toggle_expanded(category);
                Task::none()
            }
            Message::SearchInput(text) => {
                self.settings.ui.search = text;
                Task::none()
            }
            Message::WindowControl(control) => {
                if let Some(id) = self.settings.window {
                    self.update_chrome(chrome::Message::WindowControl(id, control))
                } else {
                    Task::none()
                }
            }
            Message::DragWindow => {
                self.settings.pending_drag = true;
                Task::none()
            }
            Message::ToggleMaximize => {
                if let Some(id) = self.settings.window {
                    window::toggle_maximize(id)
                } else {
                    Task::none()
                }
            }
            Message::OpenThemeMenu => {
                let position = self
                    .settings
                    .cursor
                    .unwrap_or(iced::Point::new(300.0, 180.0));
                self.settings.ui.theme_menu = Some(
                    aa_ui_iced::ContextMenu::new(position)
                        .entry(
                            aa_ui_iced::ContextMenuEntry::new("Static")
                                .selected(self.theme.selection == "static")
                                .on_press(Message::ThemeSelection("static".into())),
                        )
                        .entry(
                            aa_ui_iced::ContextMenuEntry::new("Dynamic")
                                .selected(self.theme.selection == "dynamic")
                                .on_press(Message::ThemeSelection("dynamic".into())),
                        ),
                );
                Task::none()
            }
            Message::OpenAppearanceMenu => {
                let position = self
                    .settings
                    .cursor
                    .unwrap_or(iced::Point::new(300.0, 260.0));
                self.settings.ui.appearance_menu = Some(
                    aa_ui_iced::ContextMenu::new(position)
                        .entry(
                            aa_ui_iced::ContextMenuEntry::new("Light")
                                .selected(self.theme.mode == "light")
                                .on_press(Message::ThemeMode("light".into())),
                        )
                        .entry(
                            aa_ui_iced::ContextMenuEntry::new("Dark")
                                .selected(self.theme.mode == "dark")
                                .on_press(Message::ThemeMode("dark".into())),
                        )
                        .entry(
                            aa_ui_iced::ContextMenuEntry::new("System")
                                .selected(self.theme.mode == "system")
                                .on_press(Message::ThemeMode("system".into())),
                        ),
                );
                Task::none()
            }
            Message::CloseThemeMenu => {
                self.settings.ui.theme_menu = None;
                self.settings.ui.appearance_menu = None;
                self.settings.ui.theme_name_menu = None;
                self.settings.ui.light_theme_menu = None;
                self.settings.ui.dark_theme_menu = None;
                Task::none()
            }
            Message::OpenThemeNameMenu => {
                let position = self
                    .settings
                    .cursor
                    .unwrap_or(iced::Point::new(300.0, 220.0));
                let menu =
                    self.theme_names_menu(position, &self.theme.name, Message::ThemeName);
                self.settings.ui.theme_name_menu = Some(menu);
                Task::none()
            }
            Message::OpenLightThemeMenu => {
                let position = self
                    .settings
                    .cursor
                    .unwrap_or(iced::Point::new(300.0, 300.0));
                let menu =
                    self.theme_names_menu(position, &self.theme.light, Message::ThemeLight);
                self.settings.ui.light_theme_menu = Some(menu);
                Task::none()
            }
            Message::OpenDarkThemeMenu => {
                let position = self
                    .settings
                    .cursor
                    .unwrap_or(iced::Point::new(300.0, 360.0));
                let menu =
                    self.theme_names_menu(position, &self.theme.dark, Message::ThemeDark);
                self.settings.ui.dark_theme_menu = Some(menu);
                Task::none()
            }
            Message::ThemeLight(value) => {
                self.settings.ui.light_theme_menu = None;
                self.theme.set_light(value.clone());
                self.apply_theme();
                if let Err(error) = aacode_settings::set_theme_string(
                    &crate::settings_file_path(),
                    "light",
                    &value,
                ) {
                    eprintln!("写回浅色主题失败：{error}");
                }
                Task::none()
            }
            Message::ThemeDark(value) => {
                self.settings.ui.dark_theme_menu = None;
                self.theme.set_dark(value.clone());
                self.apply_theme();
                if let Err(error) = aacode_settings::set_theme_string(
                    &crate::settings_file_path(),
                    "dark",
                    &value,
                ) {
                    eprintln!("写回深色主题失败：{error}");
                }
                Task::none()
            }
            Message::ThemeMode(value) => {
                self.settings.ui.theme_menu = None;
                self.theme.set_mode(value.clone());
                self.apply_theme();
                if let Err(error) =
                    aacode_settings::set_theme_string(&crate::settings_file_path(), "mode", &value)
                {
                    eprintln!("写回主题设置失败：{error}");
                }
                Task::none()
            }
            Message::ThemeSelection(value) => {
                self.settings.ui.theme_menu = None;
                self.theme.set_selection(value.clone());
                self.apply_theme();
                if let Err(error) = aacode_settings::set_theme_string(
                    &crate::settings_file_path(),
                    "selection",
                    &value,
                ) {
                    eprintln!("写回主题选择方式失败：{error}");
                }
                Task::none()
            }
            Message::ThemeName(value) => {
                self.settings.ui.theme_name_menu = None;
                self.theme.set_name(value.clone());
                self.apply_theme();
                let _ = aacode_settings::set_theme_string(
                    &crate::settings_file_path(),
                    "name",
                    &value,
                );
                Task::none()
            }
            Message::ProxyInput(value) => {
                self.settings.ui.proxy_value = value.clone();
                let trimmed = value.trim();
                // 空串 = 跟随环境变量；非空只接受 http/https（socks 未启用）。
                if !trimmed.is_empty()
                    && !(trimmed.starts_with("http://") || trimmed.starts_with("https://"))
                {
                    return Task::none();
                }
                if let Err(error) =
                    aacode_settings::set_proxy(&crate::settings_file_path(), trimmed)
                {
                    eprintln!("写回 proxy 失败：{error}");
                }
                Task::none()
            }
            Message::UsePreset(value) | Message::ButtonLayoutInput(value) => {
                self.settings.ui.button_layout_value = value.clone();
                // 无效值不应用、不写盘（明确拒绝，不静默降级）。
                let valid = matches!(value.as_str(), "platform_default" | "standard")
                    || aa_ui_iced::WindowButtonLayout::parse(&value).is_ok();
                if !valid {
                    return Task::none();
                }
                self.chrome.button_layout = button_layout_from_setting(&value);
                if let Err(error) =
                    aacode_settings::set_button_layout(&crate::settings_file_path(), &value)
                {
                    eprintln!("写回设置失败：{error}");
                }
                Task::none()
            }
            Message::ClientRevoke(client_id) => {
                // 撤销由 server 执行：应答带回新的整份列表（含 revoked_at），
                // 该客户端的现有连接也会被 server 断开。
                if self.connection.server.is_none() {
                    return Task::none();
                }
                self.send_method(aacode_contracts::ClientMethod::ClientRevoke(
                    aacode_contracts::ClientRevokeRequest { client_id },
                ));
                Task::none()
            }
            Message::ServerConnect(server_id) => {
                // 目录里的 server 用保存的长效凭据连接（与启动时自动连接同一条路径）。
                let Some(entry) = self
                    .connection
                    .catalog
                    .entries()
                    .into_iter()
                    .find(|entry| entry.server_id == server_id)
                else {
                    return Task::none();
                };
                // TODO(routes)：按 RouteKind 顺序选路；这里先用第一条带地址的路由。
                let Some(route) = entry.routes.iter().find(|route| route.host.is_some()) else {
                    return Task::none();
                };
                let host = route.host.clone().unwrap_or_default();
                // 存档直连：地址从接入配置取，凭据按同一个 connection_id 取；
                // 没有可用配置时按目录里的地址临时配对。
                let request = match route.target.connection_id().map(str::to_owned) {
                    Some(connection_id)
                        if self
                            .connection
                            .profiles
                            .get(&aacode_connection::ConnectionId::new(connection_id.clone()))
                            .is_some() =>
                    {
                        let Some(credential) = self.connection.credentials.token(&connection_id)
                        else {
                            let message = format!(
                                "{} 没有保存的凭据：请用配对码重新连接一次",
                                entry.label
                            );
                            self.connection.status = message.clone();
                            return self.show_error_toast(message);
                        };
                        crate::connection::desktop_target(
                            aacode_connection::ConnectionTarget::bearer(connection_id),
                            credential,
                        )
                    }
                    _ => {
                        let Some(credential) = self.connection.credentials.token(&entry.server_id)
                        else {
                            let message = format!(
                                "{} 没有保存的凭据：请用配对码重新连接一次",
                                entry.label
                            );
                            self.connection.status = message.clone();
                            return self.show_error_toast(message);
                        };
                        crate::connection::desktop_pairing(host.clone(), credential)
                    }
                };
                self.overlays.connect_menu = None;
                self.connection.active = Some(request.expecting(entry.server_id.clone()));
                self.connection.connected_host = host.clone();
                self.connection.status = format!("连接 {host}…");
                self.active_panel_mut().clear_chat();
                Task::none()
            }
            Message::ServerRemove(server_id) => {
                // 目录与凭据都要删：只删目录会留下一份没人用的凭据。
                // 凭据按接入配置 id（Bearer / Ssh）或 server_id（主环境）落库。
                let catalog = self.connection.catalog.clone();
                let credentials = self.connection.credentials.clone();
                let credential_key = self
                    .connection
                    .catalog
                    .entries()
                    .into_iter()
                    .find(|entry| entry.server_id == server_id)
                    .and_then(|entry| {
                        entry
                            .routes
                            .into_iter()
                            .find_map(|route| route.target.connection_id().map(str::to_owned))
                    })
                    .unwrap_or_else(|| server_id.clone());
                Task::perform(
                    async move {
                        credentials.remove(&credential_key).await?;
                        catalog.remove(&server_id).await
                    },
                    Message::ServerRemoved,
                )
                .map(AppMessage::Settings)
            }
            Message::ServerRemoved(result) => {
                if let Err(error) = result {
                    return self.show_error_toast(format!("移除 server 失败: {error}"));
                }
                Task::none()
            }
        }
    }

    /// 主题的唯一出口：设置变了就重算调色板。
    pub(crate) fn apply_theme(&mut self) {
        self.theme_palette = self.theme.palette();
    }

    /// 拉一次已配对客户端；未连接时保持现状（列表归 server 管，不在本地编造）。
    fn refresh_clients(&mut self) {
        if self.connection.server.is_none() {
            return;
        }
        self.send_method(aacode_contracts::ClientMethod::ClientList);
    }

    /// 设置窗口内容（含菜单浮层与缩放热区）。
    pub(crate) fn view_settings_window(
        &self,
        window_id: window::Id,
    ) -> iced::Element<'_, AppMessage> {
        // Environments 页的数据源：连接目录 + 当前连接状态（目录只读，不改配置）。
        let servers: Vec<settings_ui::ServerEntry> = self
            .connection
            .catalog
            .entries()
            .into_iter()
            .map(|entry| {
                let connected = self.connection.server.is_some()
                    && self.connection.connected_host == entry.primary_host();
                // 当前连接以握手拿到的设备类型/版本为准，其余用目录里上次记录的值。
                let machine = if connected {
                    self.connection
                        .server_machine
                        .clone()
                        .or_else(|| entry.machine.clone())
                } else {
                    entry.machine.clone()
                };
                let version = if connected {
                    self.connection
                        .server_version
                        .clone()
                        .or_else(|| entry.version.clone())
                } else {
                    entry.version.clone()
                };
                settings_ui::ServerEntry {
                    server_id: entry.server_id.clone(),
                    label: entry.label.clone(),
                    host: entry.primary_host().to_owned(),
                    machine,
                    version,
                    connected,
                }
            })
            .collect();
        let content = settings_ui::window_view(
            &self.settings.ui,
            &self.theme,
            &self.theme_palette,
            servers,
            // agent provider 列表来自 server 配置流（App::sessions.agents 是它的镜像）。
            &self.sessions.agents,
            self.chrome.button_layout,
            self.settings.focused,
        )
        .map(AppMessage::Settings);
        // 设置窗口同样关掉了系统装饰，需要自绘缩放热区。
        iced::widget::Stack::with_children(vec![content.boxed(), crate::chrome::resize_handles(window_id).boxed()])
            .width(iced::Length::Fill)
            .height(iced::Length::Fill)
            .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_window_opens_and_closes() {
        let (mut app, _) = App::boot();
        assert!(app.settings.window.is_none());
        let _ = app.update(AppMessage::Settings(Message::Open));
        let id = app.settings.window.expect("设置窗口已打开");
        // 自绘标题栏的关闭按钮走 WindowControl，窗口真正关掉后由 WindowClosed 清状态。
        let _ = app.update(AppMessage::Chrome(chrome::Message::WindowClosed(id)));
        assert!(app.settings.window.is_none());
    }

    /// 已开的设置窗口不重复开，但要请求激活（不能直接 `Task::none()`）。
    #[test]
    fn reopening_settings_requests_activation() {
        let (mut app, _) = App::boot();
        let _ = app.update(AppMessage::Settings(Message::Open));
        let opened = app.settings.window.expect("第一次应开窗");

        let task = app.update(AppMessage::Settings(Message::Open));
        assert_eq!(app.settings.window, Some(opened), "不应重复开窗");
        assert!(task.units() > 0, "已开时应请求激活，而不是什么都不做");
    }

    /// 改主题只改一份状态：设置界面读到的就是 App 的主题设置。
    #[test]
    fn theme_selection_has_a_single_source() {
        let (mut app, _) = App::boot();
        // 初始值来自开发者本机的 settings.jsonc，不能假设成某个固定值；
        // 这里只验证「切换后两处读到的是同一份」。
        let target = if app.theme.selection == "static" {
            "dynamic"
        } else {
            "static"
        };
        let _ = app.update(AppMessage::Settings(Message::ThemeSelection(
            target.into(),
        )));
        assert_eq!(app.theme.selection, target);
        assert_eq!(app.theme.palette(), app.theme_palette);
    }

    /// 改 button_layout 后，标题栏与两侧 sidebar 读到的是同一份。
    #[test]
    fn button_layout_has_a_single_source() {
        let (mut app, _) = App::boot();
        let _ = app.update(AppMessage::Settings(Message::UsePreset("standard".into())));
        let expected = app.chrome.button_layout;
        assert_eq!(expected.right[0], Some(aa_ui_iced::WindowControl::Minimize));
        // view 时两侧都从宿主拿布局，不再各存一份。
        let _ = app.view(iced::window::Id::unique());
    }

    /// 设置窗口开着时，主窗口标题栏的拖拽 / 双击必须仍指向主窗口。
    #[test]
    fn main_title_bar_actions_target_the_main_window_with_settings_open() {
        let (mut app, _) = App::boot();
        let _ = app.update(AppMessage::Settings(Message::Open));
        let settings_window = app.settings.window.expect("设置窗口已打开");
        let main_window = iced::window::Id::unique();
        assert_ne!(main_window, settings_window);

        let _ = app.update(AppMessage::Chrome(chrome::Message::DragWindow(main_window)));
        assert_eq!(
            app.chrome.pending_window_drag,
            Some(main_window),
            "拖拽目标是按下的标题栏所在窗口"
        );
        let drag = app.update(AppMessage::Chrome(chrome::Message::CursorMoved(
            iced::Point::new(1.0, 1.0),
            main_window,
        )));
        assert!(drag.units() > 0, "移动后应真正开始拖拽");
        assert_eq!(app.chrome.pending_window_drag, None);

        let control = app.update(AppMessage::Chrome(chrome::Message::WindowControl(
            main_window,
            aa_ui_iced::WindowControl::Maximize,
        )));
        assert!(control.units() > 0, "双击 maximize 也应作用于主窗口");
    }

    /// 设置界面的展示文字应能用鼠标拖选，并能被复制（Zed 同款）。
    ///
    /// 走真实事件路径：按下 → 拖动，选中逻辑由 iced 运行时（`UserInterface`）
    /// 在按下事件「未被任何 widget 捕获」时启动；随后用运行时 `Ctrl+C` 走的
    /// 同一套 `operation::text::copy` 取回选中文字。这样能顺带保证设置窗口里
    /// 没有别的 widget 抢走按下事件，导致永远选不中。
    #[test]
    fn settings_text_can_be_drag_selected_and_copied() {
        use iced::advanced::widget::{operation, Operation};

        let (app, _) = App::boot();
        let id = iced::window::Id::unique();
        let mut ui = iced_test::simulator(app.view_settings_window(id)).resize((1200.0, 900.0));

        let bounds = ui
            .find("General Settings")
            .expect("设置页应有 General Settings 分组标题")
            .bounds();
        let start = iced::Point::new(bounds.x + 2.0, bounds.center_y());
        let end = iced::Point::new(bounds.x + bounds.width - 2.0, bounds.center_y());

        ui.simulate([iced::Event::Mouse(iced::mouse::Event::CursorMoved {
            position: start,
        })]);
        ui.point_at(start);
        ui.simulate([iced::Event::Mouse(iced::mouse::Event::ButtonPressed(
            iced::mouse::Button::Left,
        ))]);
        // 每个事件单独送入，和真实事件循环一致（运行时的选区更新发生在一次
        // `update` 的事件批次之后，拖拽状态在松开时清掉）。
        ui.point_at(end);
        ui.simulate([iced::Event::Mouse(iced::mouse::Event::CursorMoved {
            position: end,
        })]);
        ui.simulate([iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
            iced::mouse::Button::Left,
        ))]);

        let mut copy = operation::text::copy();
        ui.operate(&mut operation::black_box(&mut copy));

        match copy.finish() {
            operation::Outcome::Some(text) => assert!(
                text.contains("General Settings"),
                "拖选的文字应包含分组标题，实际 {text:?}"
            ),
            _ => panic!("设置界面的文字应能被拖选并复制"),
        }
    }
}
