//! 左侧边栏：线程列表，对应 Zed `crates/sidebar/src/sidebar.rs`。
//!
//! 形状按项目组件惯例：struct（应用状态）+ Message enum + `view` 自由函数。
//! 只发左侧栏自己的意图；窗口壳相关（切换/拖拽/窗口按钮）也在本枚举里，
//! 但不会出现右侧栏专属的条目。

use iced::widget::Widget;
use std::rc::Rc;
use std::time::SystemTime;

use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{
    Divider, Icon, IconButton, IconSize, ThreadItem, WindowButtonLayout, WindowControl,
};
use iced::widget::{column, container, row, text, Space};
use iced::{Alignment, Element, Length};
use workspace::{Sidebar, SidebarSide};

use crate::thread_status::{self, ThreadStatus};

/// 侧边栏一行线程的 UI 投影（对齐 t3code `EnvironmentThreadShell` = ThreadShell + runtime）。
/// 保留完整 `ThreadMeta`（草稿为 None），只额外挂 UI 派生的环境/展示信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadMetaView {
    /// 环境归属（对齐 t3code `EnvironmentThreadShell.environmentId`）。
    /// aacode 单环境，值来自当前连接的 server_id；未连接时为空串。
    pub environment_id: String,
    /// 完整线程元数据；新线程的 `session_id` 为 `None`（`is_draft_thread()`）。
    pub metadata: acp_types::ThreadMeta,
    /// 草稿线程的未发送消息文本（与 metadata.title 正交：title 是线程名，
    /// draft_text 是输入框内容；草稿标题由它动态派生，对齐 Zed `display_label_for_draft`）。
    pub draft_text: Option<String>,
    /// 状态持续时间起点（从 metadata.status_started_at 解析）。
    pub since: SystemTime,
    /// 环境信息（server_label / machine）：不属于 thread 数据，来自连接。
    pub server_label: Option<String>,
    pub server_machine: Option<String>,
}

impl ThreadMetaView {
    /// 标题只有一份数据源：metadata.title（对齐 t3code）。
    /// 草稿线程的 title 在构造 view 时由消息草稿派生后写入 metadata。
    /// 是否有未发送的消息草稿（对齐 t3code `hasUnsentDraft`）：
    /// 草稿线程始终有内容，已有线程则看输入框是否有文本。
    pub fn has_unsent_draft(&self) -> bool {
        self.draft_text.as_deref().is_some_and(|text| !text.trim().is_empty())
    }

    pub fn display_title(&self) -> String {
        if self.metadata.is_draft_thread() {
            return crate::projects::draft_label(self.draft_text.as_deref().unwrap_or(""));
        }
        self.metadata
            .title
            .clone()
            .unwrap_or_else(|| "New Thread".to_owned())
    }
}

/// 一个项目分组：项目名 + 它下面的会话。对应 Zed sidebar 的 project → thread 层级。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectGroupInfo {
    pub id: String,
    pub title: String,
    /// server 探测到的项目 favicon 路径（缺失时渲染 Folder 图标）。
    pub favicon_data: Option<String>,
    pub threads: Vec<ThreadMetaView>,
    /// 当前选中的项目：标题用主文字色，否则用 muted（与 Zed 一致）。
    pub active: bool,
}

/// 侧边栏应用状态：列表、当前打开项。宽度归组件自己（见 `impl Sidebar`）。
#[derive(Debug)]
pub struct ThreadSidebar {
    width: f32,
    default_width: f32,
    groups: Vec<ProjectGroupInfo>,
    active: Option<String>,
    /// 项目范围过滤：None = All Projects（显示全部线程），Some(id) = 只显示该项目线程。
    scope: Option<String>,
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
            active: None,
            scope: None,
        }
    }

    /// 用「项目 → 会话」替换列表（Zed 式层级）。
    pub fn set_groups(&mut self, groups: Vec<ProjectGroupInfo>) {
        self.groups = groups;
    }

    /// 当前渲染用的分组（只读）。
    pub fn groups(&self) -> &[ProjectGroupInfo] {
        &self.groups
    }

    /// 就地更新某条草稿线程的 draft_text（输入时只改这一行，不重建列表）。
    /// 就地更新一条真实线程的 metadata（shell 流更新时不重建整个列表，避免闪烁）。
    pub fn update_thread_meta(&mut self, thread_id: &str, meta: &acp_types::ThreadMeta) -> bool {
        for group in &mut self.groups {
            if let Some(view) = group.threads.iter_mut().find(|view| {
                view.metadata.thread_id == thread_id && !view.metadata.is_draft_thread()
            }) {
                view.metadata = meta.clone();
                view.since = meta
                    .status_started_at
                    .as_deref()
                    .and_then(|started| started.parse::<u64>().ok())
                    .map(|secs| std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
                    .unwrap_or(view.since);
                return true;
            }
        }
        false
    }

    pub fn update_draft_text(&mut self, thread_id: &str, text: String) {
        for group in &mut self.groups {
            if let Some(view) = group.threads.iter_mut().find(|view| {
                view.metadata.thread_id == thread_id && view.metadata.is_draft_thread()
            }) {
                view.draft_text = Some(text);
                return;
            }
        }
    }



    pub fn set_scope(&mut self, scope: Option<String>) {
        self.scope = scope;
    }

    pub fn scope(&self) -> Option<&str> {
        self.scope.as_deref()
    }

    pub fn activate(&mut self, id: String) {
        self.active = Some(id);
    }

    /// 清除高亮（进入项目草稿：还没有对应的会话行）。
    pub fn deactivate(&mut self) {
        self.active = None;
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
    /// 空侧边栏里的 Clone Repository（尚无克隆能力，给明确反馈）。
    CloneRepository,
    /// 打开某条线程。
    OpenThread(String),
    /// 选中/折叠一个项目分组（会话归在对应项目下）。
    ActivateProject(String),
    /// 项目头的 `+`：弹出 "New Thread In…" 菜单（Zed `Start New Agent Thread`）。
    NewThreadInProject(String),
    /// 项目头的 `···`：弹出项目菜单（移除项目）。
    ProjectMore(String),
    /// 窗口按钮（标题栏让位、由 sidebar header 画）。
    WindowControl(WindowControl),
    /// 在 header 空白处按下拖拽窗口（等价于标题栏拖拽）。
    DragWindow,
}


/// 项目 monogram：对齐 t3code `projectMonogram`（两字母，汉字等单字形脚本取一个）。
fn project_monogram(name: &str) -> String {
    let name = name.trim();
    if name.is_empty() {
        return "PR".to_owned();
    }
    let chars: Vec<char> = name.chars().filter(|c| c.is_alphanumeric()).collect();
    if chars.is_empty() {
        return "PR".to_owned();
    }
    let first = chars[0].to_uppercase().next().unwrap_or(chars[0]);
    // 汉字/日文/韩文取单字
    if first >= '\u{4e00}' && first <= '\u{9fff}' {
        return first.to_string();
    }
    let second = chars
        .iter()
        .skip(1)
        .find(|c| c.is_numeric())
        .or_else(|| chars.get(1))
        .copied()
        .unwrap_or(first);
    format!("{}{}", first, second.to_uppercase().next().unwrap_or(second))
}

/// 项目图标颜色（对齐 t3code projectColor：名字 hash 取色）。
fn project_color(name: &str) -> iced::Color {
    const COLORS: &[(u8, u8, u8)] = &[
        (59, 130, 246),  // blue
        (16, 185, 129),  // green
        (245, 158, 11),  // amber
        (239, 68, 68),   // red
        (168, 85, 247),  // purple
        (20, 184, 166),  // teal
    ];
    let mut index = 0u32;
    for ch in name.to_lowercase().chars() {
        index = (index.wrapping_mul(31).wrapping_add(ch as u32)) % COLORS.len() as u32;
    }
    let (r, g, b) = COLORS[index as usize];
    iced::Color::from_rgb8(r, g, b)
}

/// 项目图标（对齐 t3code ProjectFavicon）：favicon 字节 → 2 字母 monogram → Folder 图标。
pub(crate) fn project_icon_element<'a, Message: Clone + 'a>(
    favicon_data: Option<&str>,
    title: &str,
    theme: &'a AppTheme,
) -> Element<'a, Message> {
    use base64::Engine as _;
    let decoded = favicon_data.and_then(|data| {
        base64::engine::general_purpose::STANDARD.decode(data).ok()
    });
    match decoded {
        Some(bytes) => iced::widget::image::Image::new(
            iced::widget::image::Handle::from_bytes(bytes),
        )
        .width(14)
        .height(14)
        .boxed(),
        None => {
            let monogram = project_monogram(title);
            let color = project_color(title);
            container(text(monogram).size(8).color(color))
                .width(14)
                .height(14)
                .align_x(iced::alignment::Horizontal::Center)
                .align_y(iced::alignment::Vertical::Center)
                .style(move |_| container::Style {
                    background: Some(iced::Background::Color(iced::Color {
                        a: 0.14,
                        ..color
                    })),
                    border: iced::Border {
                        radius: 4.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .boxed()
        }
    }
}

/// 渲染整条侧边栏。`on_message` 把组件消息映射成宿主消息。
pub fn view<'a, Message: Clone + 'a>(
    state: &'a ThreadSidebar,
    theme: &'a AppTheme,
    on_message: impl Fn(self::Message) -> Message + 'a,
    map_window_control: Option<&'a dyn Fn(WindowControl) -> Message>,
    button_layout: &WindowButtonLayout,
    disable_tooltips: bool,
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
    // Projects 按钮：只显示 Folder 图标（对齐 t3code 的项目范围选择器入口）。
    let trailing = vec![acp_ui::menu_trigger_tooltip(
        IconButton::new(
            aa_icons::IconName::Folder,
            Some(add_project(self::Message::AddProject)),
        )
        .icon_size(IconSize::Small)
        .into_element(theme),
        "Projects",
        disable_tooltips,
        theme,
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

    if state.groups.iter().all(|group| group.threads.is_empty()) {
        // Zed 线程侧栏与项目面板共用同一个 ProjectEmptyState 组件。
        // Clone Repository 尚无克隆能力，点击由宿主弹 toast 反馈。
        let open_project = Rc::clone(&on_message);
        let clone_repo = Rc::clone(&on_message);
        list = list.push(
            aa_ui_iced::ProjectEmptyState::new("Threads Sidebar")
                .on_open_project(open_project(self::Message::OpenProject))
                .on_clone_repo(clone_repo(self::Message::CloneRepository))
                .into_element(theme),
        );
    } else {
        // 平铺所有线程，不按项目分组（项目仍是线程的数据归属，但侧边栏不做分组头）。
        for (group, thread) in state.groups.iter().flat_map(|group| {
            group.threads.iter().map(move |thread| (group, thread))
        }).filter(|(group, _)| {
            state.scope.as_deref().is_none_or(|scope| group.id == scope)
        }) {
                let selected = state.active.as_deref() == Some(thread.metadata.thread_id.as_str());
                let id = thread.metadata.thread_id.clone();
                let on_click = Rc::clone(&on_message);

                // t3code 默认 3 行布局（threadRowLayout.ts:79）：
                // top = 项目图标 + 项目名 + Fill + 时间/状态；middle = title；bottom = 环境 + agent。
                let project_icon = project_icon_element::<Message>(
                    group.favicon_data.as_deref(),
                    &group.title,
                    theme,
                );
                let mut top_row = row![]
                    .spacing(4)
                    .align_y(Alignment::Center);
                // t3code: 草稿图标在 top 行最前面（项目图标之前）。
                if thread.has_unsent_draft() && !selected {
                    top_row = top_row.push(
                        Icon::new(aa_icons::IconName::SquarePen)
                            .size(IconSize::XSmall)
                            .color(colors.status.warning)
                            .into_element::<Message>(theme),
                    );
                }
                top_row = top_row.push(project_icon)
                    .push(text(group.title.clone()).size(11).color(colors.text_muted).boxed())
                    .push(Space::new().width(Length::Fill).boxed());
                if !thread.metadata.is_draft_thread() {
                    let row_status = crate::thread_status::sidebar_status(&thread.metadata);
                    let status_color = row_status.color(theme);
                    if !row_status.glyph().is_empty() {
                        top_row = top_row.push(
                            text(row_status.glyph()).size(11).color(status_color).boxed(),
                        );
                    }
                    if !row_status.label().is_empty() {
                        top_row = top_row.push(
                            text(row_status.label()).size(11).color(status_color).boxed(),
                        );
                    }
                    if row_status.shows_duration() {
                        top_row = top_row.push(
                            text(thread_status::format_duration_since(thread.since))
                                .size(11)
                                .color(colors.text_muted)
                                .boxed(),
                        );
                    }
                    // agent 连接状态：○ 未连 / ◐ 连接中 / ● 已连。
                    let (connection_glyph, connection_color) = match thread.metadata.agent_connection
                    {
                        acp_types::AgentConnectionStatus::Connected => ("●", colors.text_accent),
                        acp_types::AgentConnectionStatus::Connecting => ("◐", colors.text_muted),
                        acp_types::AgentConnectionStatus::Disconnected => {
                            ("○", colors.icon_placeholder)
                        }
                    };
                    top_row = top_row.push(text(connection_glyph).size(8).color(connection_color).boxed());
                }
                let top: Element<'_, Message> = top_row.boxed();

                // bottom（对齐 t3code threadRowLayout bottom）：左侧环境，spacer，右侧 agent。
                let mut left = row![].spacing(4).align_y(Alignment::Center).push(
                    Icon::new(thread_status::server_icon(thread.server_machine.as_deref()))
                        .size(IconSize::XSmall)
                        .color(colors.icon_muted)
                        .into_element::<Message>(theme),
                );
                if let Some(label) = &thread.server_label {
                    left = left.push(text(label.clone()).size(11).color(colors.text_muted).boxed());
                }
                let right: Element<'_, Message> =
                    match thread_status::agent_icon(&thread.metadata.agent_id.as_str()) {
                        Some(icon) => Icon::new(icon)
                            .size(IconSize::XSmall)
                            .color(colors.text_accent)
                            .into_element::<Message>(theme),
                        None => text(thread_status::agent_initials(
                            thread.metadata.agent_id.as_str(),
                        ))
                        .size(11)
                        .color(colors.text_accent)
                        .boxed(),
                    };
                let meta: Element<'_, Message> = row![]
                    .spacing(4)
                    .align_y(Alignment::Center)
                    .push(left.boxed())
                    .push(Space::new().width(Length::Fill).boxed())
                    .push(right)
                    .boxed();
                let meta: Element<'_, Message> = meta.boxed();

                // 行首不再放图标；agent 图标在第二行。hover/selected 背景铺满整宽：
                // 不在外层包带 padding 的 container，间距全交给 ThreadItem 自己。
                let item = ThreadItem::new(theme, "")
                    .title(thread.display_title())
                    .top(top)
                    .meta(meta);
                let item = item
                    .padding(iced::Padding {
                        top: 4.0,
                        right: 10.0,
                        bottom: 4.0,
                        left: 6.0,
                    })
                    .selected(selected)
                    .on_click(move || on_click(self::Message::OpenThread(id.clone())));
            list = list.push(item.into_element());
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
        .boxed()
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
        disable_tooltips: bool,
    ) -> Element<'a, Self::Message> {
        view(
            self,
            theme,
            |message| message,
            map_window_control,
            button_layout,
            disable_tooltips,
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

    fn test_metadata(id: &str) -> acp_types::ThreadMeta {
        acp_types::ThreadMeta {
            thread_id: id.into(),
            project_id: "p".into(),
            session_id: Some(acp_types::V2SessionId::new("s")),
            agent_id: "fake".into(),
            cwd: "/tmp".into(),
            title: None,
            updated_at: None,
            status: acp_types::ThreadStatus::Ready,
            status_started_at: None,
            pending_request: None,
            archived: false,
            agent_connection: acp_types::AgentConnectionStatus::Disconnected,
            parent: None,
        }
    }

    fn test_view(id: &str, title: &str) -> ThreadMetaView {
        ThreadMetaView {
            environment_id: String::new(),
            metadata: test_metadata(id),
            draft_text: Some(title.into()),
            since: SystemTime::now(),
            server_label: None,
            server_machine: None,
        }
    }

    #[test]
    fn activate_tracks_current_thread() {
        let mut sidebar = ThreadSidebar::new();
        sidebar.set_groups(vec![ProjectGroupInfo {
            id: "p".into(),
            title: "Project".into(),
            favicon_data: None,
            threads: vec![
                test_view("a", "First"),
                test_view("b", "Second"),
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
    fn scope_starts_at_all_projects_and_updates() {
        let mut sidebar = ThreadSidebar::new();
        assert_eq!(sidebar.scope(), None, "默认显示 All Projects");
        sidebar.set_scope(Some("p1".into()));
        assert_eq!(sidebar.scope(), Some("p1"));
        sidebar.set_scope(None);
        assert_eq!(sidebar.scope(), None);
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
            false,
        );
        let mut simulator = iced_test::simulator(element);
        let target = simulator
            .find(iced_test::selector::id("empty-state-Threads Sidebar"))
            .expect("空侧边栏应渲染 ProjectEmptyState");
        let bounds = target.visible_bounds().expect("空状态应有可见边界");
        assert!(bounds.height > 0.0, "空状态高度 {}", bounds.height);
    }
}
