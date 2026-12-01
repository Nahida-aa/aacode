//! 左侧边栏：线程列表，对应 Zed `crates/sidebar/src/sidebar.rs`。
//!
//! 形状按项目组件惯例：struct（应用状态）+ Message enum + `view` 自由函数。
//! 只发左侧栏自己的意图；窗口壳相关（切换/拖拽/窗口按钮）也在本枚举里，
//! 但不会出现右侧栏专属的条目。

use std::collections::HashSet;
use std::rc::Rc;
use std::time::SystemTime;

use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{
    Divider, Icon, IconButton, IconSize, ThreadItem, WindowButtonLayout, WindowControl,
};
use iced::widget::{Space, column, container, row, text};
use iced::{Alignment, Element, Length};
use workspace::{Sidebar, SidebarSide};

use crate::thread_status::{self, ThreadStatus};

/// 一行线程的数据（对应 Zed `ThreadMetadata` 的显示部分）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadInfo {
    pub id: String,
    pub title: String,
    /// 右侧状态（语义对齐 t3code）。
    pub status: ThreadStatus,
    /// ACP agent 名（只显示图标）。
    pub agent: String,
    /// server 名（第二行左侧的「设备」）。
    pub server_label: Option<String>,
    /// server 设备类型，用来选环境图标。
    pub server_machine: Option<String>,
    /// 状态开始时间，用来算 working / waiting 的持续时间。
    pub since: SystemTime,
}

impl ThreadInfo {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            status: ThreadStatus::Ready,
            agent: String::new(),
            server_label: None,
            server_machine: None,
            since: SystemTime::now(),
        }
    }
}

/// 一个项目分组：项目名 + 它下面的会话。对应 Zed sidebar 的 project → thread 层级。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectGroupInfo {
    pub id: String,
    pub title: String,
    pub threads: Vec<ThreadInfo>,
    /// 当前选中的项目：标题用主文字色，否则用 muted（与 Zed 一致）。
    pub active: bool,
}

/// 侧边栏应用状态：列表、当前打开项。宽度归组件自己（见 `impl Sidebar`）。
#[derive(Debug)]
pub struct ThreadSidebar {
    width: f32,
    default_width: f32,
    groups: Vec<ProjectGroupInfo>,
    collapsed: HashSet<String>,
    /// 当前悬停的项目 id（Zed 整行高亮，没有 selected 底色）。
    hovered_project: Option<String>,
    active: Option<String>,
}

impl Default for ThreadSidebar {
    fn default() -> Self {
        Self::new()
    }
}

impl ThreadSidebar {
    pub fn new() -> Self {
        Self {
            width: 260.0,
            default_width: 260.0,
            groups: Vec::new(),
            collapsed: HashSet::new(),
            hovered_project: None,
            active: None,
        }
    }

    /// 用「项目 → 会话」替换列表（Zed 式层级）。
    pub fn set_groups(&mut self, groups: Vec<ProjectGroupInfo>) {
        self.groups = groups;
    }

    pub fn set_hovered_project(&mut self, id: Option<String>) {
        self.hovered_project = id;
    }

    pub fn toggle_project(&mut self, id: String) {
        if !self.collapsed.remove(&id) {
            self.collapsed.insert(id);
        }
    }

    pub fn activate(&mut self, id: String) {
        self.active = Some(id);
    }

    #[cfg(test)]
    pub fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }
}

/// 左侧栏抛给宿主的消息。
#[derive(Debug, Clone)]
pub enum Message {
    /// 侧边栏顶部的切换按钮（关闭本侧边栏）。
    Toggle,
    /// 侧边栏顶部的搜索按钮。
    Search,
    /// Add Project（FolderAdd 图标）。
    AddProject,
    /// 空侧边栏里的 Open Project（Zed `ProjectEmptyState`），直接弹目录选择框。
    OpenProject,
    /// 打开某条线程。
    ActivateThread(String),
    /// 选中/折叠一个项目分组（会话归在对应项目下）。
    ActivateProject(String),
    /// 项目头的 `+`：弹出 "New Thread In…" 菜单（Zed `Start New Agent Thread`）。
    NewThreadInProject(String),
    /// 项目头的 `···`：项目菜单（暂未实现）。
    ProjectMore(String),
    /// 项目头悬停进入/离开。
    ProjectHovered(String, bool),
    /// 窗口按钮（标题栏让位、由 sidebar header 画）。
    WindowControl(WindowControl),
    /// 在 header 空白处按下拖拽窗口（等价于标题栏拖拽）。
    DragWindow,
}

/// 渲染整条侧边栏。`on_message` 把组件消息映射成宿主消息。
pub fn view<'a, Message: Clone + 'a>(
    state: &'a ThreadSidebar,
    theme: &'a AppTheme,
    on_message: impl Fn(self::Message) -> Message + 'a,
    map_window_control: Option<&'a dyn Fn(WindowControl) -> Message>,
    button_layout: &WindowButtonLayout,
) -> Element<'a, Message> {
    let on_message: Rc<dyn Fn(self::Message) -> Message + 'a> = Rc::new(on_message);
    let colors = theme.colors();

    // 侧边栏顶部顺序（与标题栏一致）：窗口按钮 → 切换按钮 → 搜索按钮 →
    // Fill → Add Project。镜像布局/尺寸/取色交给 sidebar_header 统一处理。
    let toggle = Rc::clone(&on_message);
    let search = Rc::clone(&on_message);
    let add_project = Rc::clone(&on_message);
    let drag = Rc::clone(&on_message);
    let zoom = Rc::clone(&on_message);
    let leading = vec![
        IconButton::new(
            aa_icons::IconName::ThreadsSidebarLeftOpen,
            Some(toggle(self::Message::Toggle)),
        )
        .icon_size(IconSize::Small)
        .into_element(theme),
        IconButton::new(
            aa_icons::IconName::MagnifyingGlass,
            Some(search(self::Message::Search)),
        )
        .icon_size(IconSize::Small)
        .into_element(theme),
    ];
    let trailing = vec![aa_ui_iced::tooltip(
        theme,
        IconButton::new(
            aa_icons::IconName::FolderAdd,
            Some(add_project(self::Message::AddProject)),
        )
        .icon_size(IconSize::Small)
        .into_element(theme),
        "Add Project",
    )];
    let header = crate::sidebar_header::view(
        theme,
        button_layout,
        SidebarSide::Left,
        map_window_control,
        leading,
        trailing,
        drag(self::Message::DragWindow),
        zoom(self::Message::WindowControl(WindowControl::Maximize)),
    );

    // Zed `sidebar.rs:7653`：header 底部 1px border_b_1（有项目时），
    // 分隔 header 与下面线程列表。
    let header_rule = Divider::horizontal()
        .color(colors.border)
        .into_element::<Message>(theme);

    // 横线紧贴 header 底部（Zed 的 border_b_1 零间距），间距放在横线下方。
    let mut list = column![header, header_rule].spacing(0);

    if state.groups.is_empty() {
        // Zed `sidebar.rs:7577` render_empty_state：没有项目时不是空白，
        // 而是 ProjectEmptyState("Threads Sidebar") + Open Project / Clone Repository。
        // Clone Repository 我们没实现，不放点了没反应的假按钮。
        let open_project = Rc::clone(&on_message);
        list = list.push(
            container(
                column![
                    text("Choose one of the options below to use the Threads Sidebar")
                        .size(13)
                        .color(colors.text_muted),
                    aa_ui_iced::Button::new(
                        "Open Project",
                        Some(open_project(self::Message::OpenProject)),
                    )
                    .into_element(theme),
                ]
                .spacing(8)
                .align_x(Alignment::Center),
            )
            .id("aacode-threads-empty")
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill),
        );
    } else {
        for (index, group) in state.groups.iter().enumerate() {
            // Zed：非首个分组上方 1px 分隔线（render_list_entry 的 border_t_1）。
            if index > 0 {
                list = list.push(
                    Divider::horizontal()
                        .color(colors.border)
                        .into_element::<Message>(theme),
                );
            }
            let collapsed = state.collapsed.contains(&group.id);
            let on_group = Rc::clone(&on_message);
            let gid = group.id.clone();
            let on_new = Rc::clone(&on_message);
            let on_more = Rc::clone(&on_message);
            let new_id = group.id.clone();
            let more_id = group.id.clone();
            let on_enter = Rc::clone(&on_message);
            let on_exit = Rc::clone(&on_message);
            let enter_id = group.id.clone();
            let exit_id = group.id.clone();
            let hovered = state.hovered_project.as_deref() == Some(group.id.as_str());
            let header = aa_ui_iced::ListHeader::new(theme, group.title.clone())
                .expanded(!collapsed)
                .selected(group.active)
                .hovered(hovered)
                .on_press(move || on_group(self::Message::ActivateProject(gid.clone())))
                .on_new(on_new(self::Message::NewThreadInProject(new_id)))
                .on_more(on_more(self::Message::ProjectMore(more_id)))
                .into_element();
            let header = iced::widget::mouse_area(header)
                .on_enter(on_enter(self::Message::ProjectHovered(enter_id, true)))
                .on_exit(on_exit(self::Message::ProjectHovered(exit_id, false)));
            list = list.push(header);
            if collapsed {
                continue;
            }
            if group.threads.is_empty() {
                // Zed：展开但无会话 → "No threads yet"（placeholder 色 + 圆点）。
                list = list.push(
                    container(
                        row![
                            text("●").size(8).color(colors.icon_placeholder),
                            text("No threads yet")
                                .size(12)
                                .color(colors.text_placeholder),
                        ]
                        .spacing(7),
                    )
                    .padding(iced::Padding {
                        top: 4.0,
                        right: 8.0,
                        bottom: 8.0,
                        left: 8.0,
                    }),
                );
                continue;
            }
            for thread in &group.threads {
                let selected = state.active.as_deref() == Some(thread.id.as_str());
                let id = thread.id.clone();
                let on_click = Rc::clone(&on_message);

                // 第二行：左边「环境图标 + 名字 / agent 图标」，右边状态 + 持续时间。
                // 对齐 t3code 的 metaLine，但 status 放在右侧（t3code 放标题行）。
                let mut meta = row![].spacing(4).align_y(Alignment::Center).push(
                    Icon::new(thread_status::server_icon(
                        thread.server_machine.as_deref(),
                    ))
                    .size(IconSize::XSmall)
                    .color(colors.icon_muted)
                    .into_element::<Message>(theme),
                );
                if let Some(label) = &thread.server_label {
                    meta = meta.push(text(label.clone()).size(11).color(colors.text_muted));
                }
                meta = meta.push(text("/").size(11).color(colors.icon_placeholder));
                meta = match thread_status::agent_icon(&thread.agent) {
                    Some(icon) => meta.push(
                        Icon::new(icon)
                            .size(IconSize::XSmall)
                            .color(colors.text_accent)
                            .into_element::<Message>(theme),
                    ),
                    // t3code 的无品牌 fallback：名字首字母（最多两个词）。
                    None => meta.push(
                        text(thread_status::agent_initials(&thread.agent))
                            .size(11)
                            .color(colors.text_accent),
                    ),
                };
                meta = meta.push(Space::new().width(Length::Fill));
                let status_color = thread.status.color(theme);
                // ready 在 t3code 里不显示 "Ready"：已读显示相对时间，未读才显示 Done。
                // 我们不做未读追踪，统一显示空闲时长。
                if !thread.status.glyph().is_empty() {
                    meta = meta.push(text(thread.status.glyph()).size(11).color(status_color));
                }
                if !thread.status.label().is_empty() {
                    meta = meta.push(text(thread.status.label()).size(11).color(status_color));
                }
                if thread.status.shows_duration() {
                    meta = meta.push(
                        text(thread_status::format_duration_since(thread.since))
                            .size(11)
                            .color(colors.text_muted),
                    );
                }
                let meta: Element<'_, Message> = meta.into();

                // 行首不再放图标；agent 图标在第二行。hover/selected 背景铺满整宽：
                // 不在外层包带 padding 的 container，间距全交给 ThreadItem 自己。
                let item = ThreadItem::new(theme, "")
                    .title(thread.title.clone())
                    .meta(meta)
                    .padding(iced::Padding {
                        top: 4.0,
                        right: 10.0,
                        bottom: 4.0,
                        left: 6.0,
                    })
                    .selected(selected)
                    .on_click(move || on_click(self::Message::ActivateThread(id.clone())));
                list = list.push(item.into_element());
            }
        }
    }

    // sidebar 占满窗口全高（含上面的 header），背景贯穿；靠主区一侧 1px 竖线。
    // Zed 用 `border_r_1`，iced Border 四面同宽，所以用 Divider 当兄弟节点。
    let body = container(list)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(colors.panel_background.into()),
            ..container::Style::default()
        });

    // 竖线由 sidebar 自己画（gpui `border_r_1`），贯穿全高。
    // 拖拽手柄是 Stack overlay、不占布局空间（见 chrome.rs），只捕获鼠标。
    let separator = Divider::vertical()
        .color(colors.border)
        .into_element::<Message>(theme);
    row![body, separator]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

impl Sidebar for ThreadSidebar {
    type Message = Message;

    fn header_height(&self) -> f32 {
        aa_ui_iced::platform_title_bar_height(16.0)
    }

    fn view<'a>(
        &'a self,
        theme: &'a AppTheme,
        button_layout: &'a WindowButtonLayout,
        map_window_control: Option<&'a dyn Fn(WindowControl) -> Self::Message>,
    ) -> Element<'a, Self::Message> {
        view(
            self,
            theme,
            |message| message,
            map_window_control,
            button_layout,
        )
    }

    fn width(&self) -> f32 {
        self.width
    }

    fn set_width(&mut self, width: Option<f32>) {
        self.width = width
            .unwrap_or(self.default_width)
            .clamp(THREADS_LIST_MIN_WIDTH, THREADS_LIST_MAX_WIDTH);
    }
}

/// 与 Zed `agent_settings::THREADS_LIST_MIN/MAX_WIDTH` 同名同值。
pub const THREADS_LIST_MIN_WIDTH: f32 = 200.0;
pub const THREADS_LIST_MAX_WIDTH: f32 = 800.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activate_tracks_current_thread() {
        let mut sidebar = ThreadSidebar::new();
        sidebar.set_groups(vec![ProjectGroupInfo {
            id: "p".into(),
            title: "Project".into(),
            threads: vec![
                ThreadInfo::new("a", "First"),
                ThreadInfo::new("b", "Second"),
            ],
            active: true,
        }]);
        sidebar.activate("b".into());
        assert_eq!(sidebar.active(), Some("b"));
    }

    #[test]
    fn has_controls_tracks_button_layout_side() {
        let standard = WindowButtonLayout::linux_default();
        assert!(!crate::sidebar_header::has_controls(
            &standard,
            SidebarSide::Left
        ));
        assert!(crate::sidebar_header::has_controls(
            &standard,
            SidebarSide::Right
        ));
    }

    #[test]
    fn width_is_clamped() {
        let mut sidebar = ThreadSidebar::new();
        sidebar.set_width(Some(1.0));
        assert_eq!(sidebar.width(), THREADS_LIST_MIN_WIDTH);
        sidebar.set_width(Some(9999.0));
        assert_eq!(sidebar.width(), THREADS_LIST_MAX_WIDTH);
    }

    /// iced_test 实测：无项目时线程侧边栏渲染专门的空状态，不是空白列表。
    #[test]
    fn empty_sidebar_renders_project_empty_state() {
        let sidebar = ThreadSidebar::new();
        let theme = AppTheme::dark();
        let element = view(
            &sidebar,
            &theme,
            |message| message,
            None,
            &WindowButtonLayout::linux_default(),
        );
        let mut simulator = iced_test::simulator(element);
        let target = simulator
            .find(iced_test::selector::id("aacode-threads-empty"))
            .expect("空侧边栏应渲染 ProjectEmptyState");
        let bounds = target.visible_bounds().expect("空状态应有可见边界");
        assert!(bounds.height > 0.0, "空状态高度 {}", bounds.height);
    }
}
