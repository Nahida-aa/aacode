//! 浮层：Add Project / 连接 server / "New Thread In…" 菜单。
//!
//! 统一归属：菜单的位置、搜索文本、子菜单展开态都是宿主状态；菜单内容在
//! `view` 里由这些数据构造。组件只发「打开/关闭/选中」意图。

use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{PopoverAnchor, PopoverMenu, Toast};
use iced::widget::{button, column, container, row, text, text_input};
use iced::{Alignment, Element, Length, Task};

use crate::app::{App, Message as AppMessage};

/// 项目头 `+` 弹出的 "New Thread In…" 菜单状态。
///
/// 对应 Zed `sidebar.rs` 的 `project-header-new-thread`：`PopoverMenu` 挂在按钮上，
/// 内容是一条 header、该 project group 下的 workspace 行，以及 worktree 子菜单。
/// aacode 一个项目就是一个 workspace，所以菜单里只有一行。
#[derive(Debug, Clone, PartialEq)]
pub struct NewThreadMenu {
    /// 触发按钮右下角（窗口坐标）：菜单以 TopRight 贴在这里。
    pub anchor: iced::Point,
    /// 菜单所属项目（Zed 只列该 project group 下的 workspace）。
    pub project_id: String,
    /// `Create New Worktree…` 子菜单左上角；None = 未展开。
    pub worktree_menu: Option<iced::Point>,
}

/// 菜单宽度（Zed `CONTEXT_MENU_MIN_WIDTH`）。
const NEW_THREAD_MENU_WIDTH: f32 = 200.0;
/// 菜单条目行高：Zed 14px 字号 × Comfortable 行高 1.618 ≈ 23px。
const NEW_THREAD_MENU_ITEM_HEIGHT: f32 = 23.0;
/// 菜单/子菜单贴窗口边缘时的最小留白（Zed `snap_to_window_with_margin(8)`）。
const NEW_THREAD_MENU_MARGIN: f32 = 8.0;

/// 应用状态：所有菜单的锚点与输入。
#[derive(Debug, Default)]
pub struct Overlays {
    /// Add Project popover 的位置与搜索文本。
    pub project_menu: Option<iced::Point>,
    pub project_search: String,
    /// 项目头 `+` 的 "New Thread In…" 菜单。
    pub new_thread_menu: Option<NewThreadMenu>,
    /// 连接 server 的浮层锚点。
    pub connect_menu: Option<iced::Point>,
}

#[derive(Debug, Clone)]
pub enum Message {
    OpenProjectMenu,
    DismissProjectMenu,
    ProjectSearch(String),
    OpenConnectMenu,
    DismissConnectMenu,
    NewThreadMenuCreate,
    NewThreadMenuWorktreeHover,
    /// 子菜单占位项 `Based on main`（worktree 尚未接入）。
    NewThreadMenuWorktree,
    DismissNewThreadMenu,
}

impl App {
    pub(crate) fn update_overlays(&mut self, message: Message) -> Task<AppMessage> {
        match message {
            Message::OpenProjectMenu => {
                // Zed 把 popover 锚在触发按钮的右下角，不是光标左上角。
                // last_cursor 是点击 Add Project 时的指针（≈按钮中心）；
                // IconButton Small 盒 22×22（14px 图标 + 左右各 4px padding）。
                let center = self
                    .chrome
                    .last_cursor
                    .unwrap_or(iced::Point::new(80.0, 40.0));
                let button_half = 11.0;
                self.overlays.project_menu = Some(iced::Point::new(
                    center.x + button_half,
                    center.y + button_half,
                ));
                Task::none()
            }
            Message::DismissProjectMenu => {
                self.overlays.project_menu = None;
                Task::none()
            }
            Message::ProjectSearch(value) => {
                self.overlays.project_search = value;
                Task::none()
            }
            Message::OpenConnectMenu => {
                self.overlays.project_menu = None;
                self.overlays.connect_menu = Some(
                    self.chrome
                        .last_cursor
                        .unwrap_or(iced::Point::new(80.0, 40.0)),
                );
                Task::none()
            }
            Message::DismissConnectMenu => {
                self.overlays.connect_menu = None;
                Task::none()
            }
            Message::NewThreadMenuCreate => match self.overlays.new_thread_menu.take() {
                Some(menu) => self.start_new_thread(menu.project_id),
                None => Task::none(),
            },
            Message::NewThreadMenuWorktreeHover => {
                self.show_new_thread_worktree_menu();
                Task::none()
            }
            Message::NewThreadMenuWorktree => {
                // 占位项：Zed 会在这里建 worktree；aacode 还没有仓库/worktree 模型。
                self.overlays.new_thread_menu = None;
                self.show_toast(Toast::new("Create New Worktree: 尚未接入"))
            }
            Message::DismissNewThreadMenu => {
                self.overlays.new_thread_menu = None;
                Task::none()
            }
        }
    }

    /// 打开项目头 `+` 的 "New Thread In…" 菜单（Zed `project-header-new-thread`）。
    pub(crate) fn open_new_thread_menu(&mut self, project_id: String) {
        // 与 Add Project 同款：last_cursor ≈ 按钮中心，IconButton Small 是 22×22，
        // +11 得到按钮右下角；菜单用 TopRight 贴在按钮右下 + 1px（Zed offset(0,1)）。
        let center = self
            .chrome
            .last_cursor
            .unwrap_or(iced::Point::new(80.0, 40.0));
        self.overlays.new_thread_menu = Some(NewThreadMenu {
            anchor: iced::Point::new(center.x + 11.0, center.y + 11.0),
            project_id,
            worktree_menu: None,
        });
    }

    /// 展开 `Create New Worktree…` 子菜单：贴主菜单右侧、与悬停行顶部对齐。
    fn show_new_thread_worktree_menu(&mut self) {
        let viewport = self.chrome.viewport;
        let Some(menu) = self.overlays.new_thread_menu.as_mut() else {
            return;
        };
        if menu.worktree_menu.is_some() {
            return;
        }
        let cursor = self.chrome.last_cursor.unwrap_or(menu.anchor);
        let top = (cursor.y - NEW_THREAD_MENU_ITEM_HEIGHT / 2.0).max(NEW_THREAD_MENU_MARGIN);
        // 右侧放不下时翻到主菜单左边（Zed 子菜单同样会翻转）。
        let x = if menu.anchor.x + 1.0 + NEW_THREAD_MENU_WIDTH
            > viewport.width - NEW_THREAD_MENU_MARGIN
        {
            (menu.anchor.x - NEW_THREAD_MENU_WIDTH - 1.0).max(NEW_THREAD_MENU_MARGIN)
        } else {
            menu.anchor.x + 1.0
        };
        menu.worktree_menu = Some(iced::Point::new(x, top));
    }

    /// 所有菜单叠成的覆盖层（不含 toast / 缩放热区，宿主决定顺序）。
    pub(crate) fn view_overlays(&self) -> Element<'_, AppMessage> {
        let mut stack = iced::widget::Stack::new()
            .width(Length::Fill)
            .height(Length::Fill);

        if let Some(position) = self.overlays.connect_menu {
            let popover = PopoverMenu::new(position)
                .anchor(PopoverAnchor::TopRight)
                .offset(iced::Vector::new(-4.0, 4.0))
                .content(connect_popover_content(
                    &self.connection.remote_host,
                    &self.connection.remote_code,
                ))
                .min_width(300.0);
            stack = stack.push(popover.overlay(
                &self.theme_palette,
                self.chrome.viewport,
                AppMessage::Overlays(Message::DismissConnectMenu),
            ));
        }
        if let Some(position) = self.overlays.project_menu {
            let content =
                project_popover_content(&self.theme_palette, &self.overlays.project_search);
            // Zed Add Project：浮层 TopRight 贴在按钮 BottomRight 的 (-4,+4) 处
            // （.anchor(BottomRight) + 顶部溢出翻转，offset(-2,-2) 翻倍）。
            let popover = PopoverMenu::new(position)
                .anchor(PopoverAnchor::TopRight)
                .offset(iced::Vector::new(-4.0, 4.0))
                .content(content)
                .min_width(288.0);
            stack = stack.push(popover.overlay(
                &self.theme_palette,
                self.chrome.viewport,
                AppMessage::Overlays(Message::DismissProjectMenu),
            ));
        }
        if let Some(menu) = &self.overlays.new_thread_menu {
            let project_title = self
                .projects
                .list
                .iter()
                .find(|project| project.id == menu.project_id)
                .map(|project| project.title.as_str())
                .unwrap_or_default();
            let is_active = self.projects.current.as_deref() == Some(menu.project_id.as_str());
            stack = stack.push(new_thread_menu_overlay(
                &self.theme_palette,
                self.chrome.viewport,
                menu,
                project_title,
                is_active,
            ));
        }
        stack.into()
    }
}

/// Add Project popover 的三段内容：搜索框 / Recent Projects / 两个按钮。
/// 对应 Zed `SidebarRecentProjects::render`（`sidebar_recent_projects.rs:106`）。
fn project_popover_content<'a>(theme: &'a AppTheme, search: &'a str) -> Element<'a, AppMessage> {
    let colors = theme.colors();

    // 1. 搜索框：Zed picker 的 editor 无边框、14px UI 字号、h_9(36px) px_2p5(10px)。
    //    placeholder 用 text_placeholder（不是 text_muted，暗色主题下两者不同色）。
    let search_box = text_input("Search projects…", search)
        .on_input(|value| AppMessage::Overlays(Message::ProjectSearch(value)))
        .size(14.0)
        .padding(iced::Padding {
            top: 8.0,
            right: 10.0,
            bottom: 8.0,
            left: 10.0,
        })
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
    let divider = aa_ui_iced::Divider::horizontal()
        .color(colors.border_variant)
        .into_element::<AppMessage>(theme);

    // 2. Recent Projects：空列表文案用 text_muted，撑满宽度。
    let recent =
        container(text("Recently opened projects will show up here").color(colors.text_muted))
            .padding(iced::Padding {
                top: 16.0,
                right: 12.0,
                bottom: 20.0,
                left: 12.0,
            })
            .width(Length::Fill);

    // 3. 底部分隔线 + 两个按钮（Zed `sidebar_recent_projects.rs:393`）：
    //    border_t_1 / border_variant；按钮是 ButtonLike 默认样式——透明底、
    //    文字左对齐、宽度撑满、悬停才显 ghost_element_hover。
    let rule = aa_ui_iced::Divider::horizontal()
        .color(colors.border_variant)
        .into_element::<AppMessage>(theme);
    let footer_button = |label: &'static str, message: AppMessage| {
        button(
            container(text(label).size(13.))
                .width(Length::Fill)
                .align_x(iced::alignment::Horizontal::Left),
        )
        .on_press(message)
        .width(Length::Fill)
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
    let buttons = column![
        footer_button(
            "Open Local Folders",
            AppMessage::Projects(crate::projects::Message::OpenLocalFolder)
        ),
        footer_button(
            "Open Remote Folder",
            AppMessage::Overlays(Message::OpenConnectMenu)
        ),
    ]
    .spacing(2);

    column![search_box, divider, recent, rule, buttons]
        .spacing(0)
        .into()
}

fn connect_popover_content<'a>(host: &'a str, code: &'a str) -> Element<'a, AppMessage> {
    column![
        text("连接 aacode-server").size(14),
        text_input("主机地址:端口", host)
            .on_input(|value| AppMessage::Connection(
                crate::connection::Message::RemoteHostChanged(value)
            ))
            .padding(8),
        text_input("配对码", code)
            .on_input(|value| AppMessage::Connection(
                crate::connection::Message::RemoteCodeChanged(value)
            ))
            .on_submit(AppMessage::Connection(
                crate::connection::Message::Connect {
                    host: host.to_owned(),
                    code: code.to_owned(),
                }
            )),
        button("连接").on_press(AppMessage::Connection(
            crate::connection::Message::Connect {
                host: host.to_owned(),
                code: code.to_owned(),
            }
        )),
    ]
    .spacing(8)
    .padding(12)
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
) -> Element<'a, AppMessage> {
    let margin = NEW_THREAD_MENU_MARGIN;
    let x = menu
        .anchor
        .x
        .clamp(margin, (viewport.width - margin).max(margin));
    let y = (menu.anchor.y + 1.0).clamp(margin, (viewport.height - margin).max(margin));

    // 主菜单：TopRight 贴按钮右下角 + 1px（Zed `anchor(TopRight).offset(0,1)`）。
    let main = positioned_new_thread_menu(
        new_thread_menu_surface(
            theme,
            new_thread_menu_content(theme, project_title, is_active),
        ),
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
        .on_press(AppMessage::Overlays(Message::DismissNewThreadMenu)),
        main,
    ];

    if let Some(point) = menu.worktree_menu {
        let sx = point.x.clamp(margin, (viewport.width - margin).max(margin));
        let sy = point
            .y
            .clamp(margin, (viewport.height - margin).max(margin));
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
) -> Element<'a, AppMessage> {
    let colors = theme.colors();

    // header：Zed `ListSubHeader`（Small=12px、text_muted、h_5=20px、pb_1=4px）。
    let header = container(text("New Thread In…").size(12.0).color(colors.text_muted))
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
    let check: Option<Element<'_, AppMessage>> =
        is_active.then(|| text("✓").size(13.0).color(colors.text_accent).into());
    let workspace = new_thread_menu_entry(
        theme,
        project_title,
        check,
        AppMessage::Overlays(Message::NewThreadMenuCreate),
    );

    // 分隔线：Zed `ListSeparator`（border_variant、上下各 6px）。
    let separator = container(
        aa_ui_iced::Divider::horizontal()
            .color(colors.border_variant)
            .into_element::<AppMessage>(theme),
    )
    .width(Length::Fill)
    .padding(iced::Padding {
        top: 6.0,
        bottom: 6.0,
        ..iced::Padding::ZERO
    });

    // 子菜单触发器：Zed `menu.submenu(...)` —— 左侧文字、右侧 chevron，悬停即展开。
    let chevron: Element<'_, AppMessage> = text("›").size(14.0).color(colors.text_muted).into();
    let worktree = new_thread_menu_entry(
        theme,
        "Create New Worktree…",
        Some(chevron),
        AppMessage::Overlays(Message::NewThreadMenuWorktreeHover),
    );
    let worktree: Element<'_, AppMessage> = iced::widget::mouse_area(worktree)
        .on_enter(AppMessage::Overlays(Message::NewThreadMenuWorktreeHover))
        .into();

    column![header, workspace, separator, worktree]
        .spacing(0)
        .into()
}

/// `Create New Worktree…` 的占位子菜单。Zed 按 `worktree_create_targets` 列
/// `Based on {branch}`；aacode 还没有仓库快照，先用默认分支名占位。
fn new_thread_worktree_content<'a>(theme: &'a AppTheme) -> Element<'a, AppMessage> {
    new_thread_menu_entry(
        theme,
        "Based on main",
        None,
        AppMessage::Overlays(Message::NewThreadMenuWorktree),
    )
}

/// 菜单条目 —— Zed `ContextMenu` 的 `ListItem`（14px 字、行高 23px、圆角 4px、
/// 悬停 `ghost_element_hover`、左右 6px；加上菜单本体 4px 内边距后文字距边缘 10px）。
fn new_thread_menu_entry<'a>(
    theme: &'a AppTheme,
    label: &str,
    end: Option<Element<'a, AppMessage>>,
    on_press: AppMessage,
) -> Element<'a, AppMessage> {
    let colors = theme.colors();
    let mut content = row![
        text(label.to_owned()).size(14.0).color(colors.text),
        iced::widget::Space::new().width(Length::Fill),
    ]
    .align_y(Alignment::Center);
    if let Some(end) = end {
        content = content.push(end);
    }

    button(
        container(content)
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
    content: Element<'a, AppMessage>,
) -> Element<'a, AppMessage> {
    let colors = theme.colors();
    container(content)
        .padding(4.0)
        .width(Length::Fixed(NEW_THREAD_MENU_WIDTH))
        .style(move |_| container::Style {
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
            ..container::Style::default()
        })
        .into()
}

/// 把菜单推到 (x, y)：外层 Fill + 对齐 + 单侧 padding（iced 没有绝对定位）。
/// 只有菜单本体包 `mouse_area`（占住命中区），其余空白让底层关闭层接收点击。
fn positioned_new_thread_menu<'a>(
    body: Element<'a, AppMessage>,
    align_x: Alignment,
    padding: iced::Padding,
) -> Element<'a, AppMessage> {
    container(iced::widget::mouse_area(body).interaction(iced::mouse::Interaction::Idle))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(align_x)
        .align_y(Alignment::Start)
        .padding(padding)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_project_menu_opens_at_button_corner() {
        let (mut app, _) = App::boot();
        assert!(app.overlays.project_menu.is_none());
        app.chrome.last_cursor = Some(iced::Point::new(100.0, 20.0));
        let _ = app.update(AppMessage::Overlays(Message::OpenProjectMenu));
        // 锚点 = 按钮右下角（光标 ≈ 按钮中心 + 半尺寸 11）。
        assert_eq!(
            app.overlays.project_menu,
            Some(iced::Point::new(111.0, 31.0))
        );
        let _ = app.update(AppMessage::Overlays(Message::DismissProjectMenu));
        assert!(app.overlays.project_menu.is_none());
    }

    #[test]
    fn new_thread_menu_opens_and_closes() {
        let (mut app, _) = App::boot();
        app.chrome.last_cursor = Some(iced::Point::new(40.0, 50.0));
        let _ = app.update(AppMessage::Sessions(
            crate::sessions::Message::NewThreadInProject("p1".into()),
        ));
        let menu = app.overlays.new_thread_menu.as_ref().expect("菜单应打开");
        assert_eq!(menu.project_id, "p1");
        assert_eq!(menu.anchor, iced::Point::new(51.0, 61.0));
        let _ = app.update(AppMessage::Overlays(Message::DismissNewThreadMenu));
        assert!(app.overlays.new_thread_menu.is_none());
    }

    #[test]
    fn unfocus_closes_project_popover() {
        let (mut app, _) = App::boot();
        let _ = app.update(AppMessage::Overlays(Message::OpenProjectMenu));
        assert!(app.overlays.project_menu.is_some());
        let _ = app.update(AppMessage::Chrome(crate::chrome::Message::FocusChanged(
            false,
            iced::window::Id::unique(),
        )));
        assert!(!app.chrome.main_focused);
        assert!(app.overlays.project_menu.is_none());
    }

    /// `Create New Worktree…` 子菜单是占位：悬停展开、点击只给提示，不新建会话。
    #[test]
    fn new_thread_menu_worktree_submenu_is_a_placeholder() {
        use aacode_protocol::Project;

        let (mut app, _) = App::boot();
        app.projects.list.push(Project {
            id: "p1".into(),
            path: "/tmp".into(),
            title: "tmp-project".into(),
            created_at: "0".into(),
        });
        app.projects.current = Some("p1".into());
        app.chrome.last_cursor = Some(iced::Point::new(100.0, 60.0));
        let _ = app.update(AppMessage::Sessions(
            crate::sessions::Message::NewThreadInProject("p1".into()),
        ));

        // 悬停 `Create New Worktree…`：子菜单贴在主菜单右侧、与悬停行顶部对齐。
        app.chrome.last_cursor = Some(iced::Point::new(120.0, 120.0));
        let _ = app.update(AppMessage::Overlays(Message::NewThreadMenuWorktreeHover));
        let menu = app.overlays.new_thread_menu.as_ref().expect("菜单应打开");
        let submenu = menu.worktree_menu.expect("子菜单应展开");
        assert_eq!(submenu.x, menu.anchor.x + 1.0);
        assert_eq!(submenu.y, 120.0 - NEW_THREAD_MENU_ITEM_HEIGHT / 2.0);

        {
            let mut ui = iced_test::simulator(app.view(iced::window::Id::unique()));
            assert!(ui.find("tmp-project").is_ok(), "菜单行应显示项目名");
            assert!(ui.find("Based on main").is_ok(), "应画出占位子菜单");
        }

        // 占位项点击：关菜单 + toast，不新建会话。
        let _ = app.update(AppMessage::Overlays(Message::NewThreadMenuWorktree));
        assert!(app.overlays.new_thread_menu.is_none());
        assert!(app.toast.toast.is_some());
    }
}
