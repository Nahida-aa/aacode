//! 左侧边栏：线程列表，对应 Zed `crates/sidebar/src/sidebar.rs`。
//!
//! 形状按项目组件惯例：struct（应用状态）+ Message enum + `view` 自由函数。
//! 第一版数据是本地假数据，不接 ACP（接口还在变）。

use std::collections::HashSet;
use std::rc::Rc;

use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{
    AgentThreadStatus, IconButton, IconSize, ThreadItem, WindowButtonLayout, WindowControl,
    controls_group,
};
use iced::widget::{button, column, container, row, rule, text};
use iced::{Alignment, Element, Length};
use workspace::Sidebar;

/// 一行线程的数据（对应 Zed `ThreadMetadata` 的显示部分）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadInfo {
    pub id: String,
    pub title: String,
    pub status: AgentThreadStatus,
    /// 已格式化的时间显示（Zed 也是传格式化好的字符串）。
    pub timestamp: Option<String>,
}

impl ThreadInfo {
    pub fn new(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            status: AgentThreadStatus::Completed,
            timestamp: None,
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

/// 侧边栏应用状态：列表、当前打开项。宽度之类归组件自己（见 `impl Sidebar`）。
#[derive(Debug)]
pub struct ThreadSidebar {
    width: f32,
    default_width: f32,
    threads: Vec<ThreadInfo>,
    /// 按项目分组的会话；非空时优先渲染分组，扁平列表作为兼容回退。
    groups: Vec<ProjectGroupInfo>,
    collapsed: HashSet<String>,
    /// 当前悬停的项目 id（Zed 整行高亮，没有 selected 底色）。
    hovered_project: Option<String>,
    active: Option<String>,
    /// 与标题栏同一份系统布局；让位时 sidebar 画同侧按钮。
    button_layout: WindowButtonLayout,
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
            threads: Vec::new(),
            groups: Vec::new(),
            collapsed: HashSet::new(),
            hovered_project: None,
            active: None,
            button_layout: WindowButtonLayout::read_from_system(),
        }
    }

    /// 宿主把设置里的窗口按钮布局注入进来（不能各自再读系统，否则与标题栏不一致）。
    pub fn set_button_layout(&mut self, layout: WindowButtonLayout) {
        self.button_layout = layout;
    }

    pub fn button_layout(&self) -> WindowButtonLayout {
        self.button_layout
    }

    /// 替换列表（按显示时间倒序，调用方负责排序——与 aa-term 的 `rebuild_contents` 同款）。
    pub fn set_threads(&mut self, threads: Vec<ThreadInfo>) {
        self.threads = threads;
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

    pub fn active(&self) -> Option<&str> {
        self.active.as_deref()
    }
}

/// 该侧有没有窗口按钮（用于决定 header 容器要不要额外留 p_1 的 4px）。
fn has_controls(layout: &WindowButtonLayout, left: bool) -> bool {
    let buttons = if left { &layout.left } else { &layout.right };
    buttons.iter().any(Option::is_some)
}

/// 组件抛给宿主的消息。
#[derive(Debug, Clone)]
pub enum SidebarMessage {
    /// 侧边栏顶部的切换按钮（关闭本侧边栏）。
    Toggle,
    /// 侧边栏顶部的搜索按钮。
    Search,
    /// Add Project（FolderAdd 图标）。
    AddProject,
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
    /// Project Panel 图标按钮（右侧栏 header，对应 Zed FileTree 图标）。
    ProjectPanel,
    /// Changes Panel 图标按钮（右侧栏 header，用 Diff 的正负号图标）。
    ChangesPanel,
    /// 展开/收起文件树条目。
    ToggleEntry(std::path::PathBuf),
    /// 右侧栏切换按钮右侧的设置图标按钮。
    Settings,
}

/// 渲染整条侧边栏。`on_message` 把组件消息映射成宿主消息。
pub fn view<'a, Message: Clone + 'a>(
    state: &'a ThreadSidebar,
    theme: &'a AppTheme,
    on_message: impl Fn(SidebarMessage) -> Message + 'a,
    map_window_control: Option<&'a dyn Fn(WindowControl) -> Message>,
    button_layout: &WindowButtonLayout,
) -> Element<'a, Message> {
    let on_message: Rc<dyn Fn(SidebarMessage) -> Message + 'a> = Rc::new(on_message);
    let colors = theme.colors();

    // 侧边栏顶部顺序（与标题栏一致）：窗口三按钮 → 侧边栏切换按钮 → 搜索按钮。
    // 标题栏让出的那侧窗口按钮由 sidebar header 画，必须放在最前面，
    // 才能和标题栏的 [窗口按钮, 切换按钮] 横向顺序对齐。
    // header 统一给 4px gap（Zed gap_1）；窗口按钮组自己还有 12px padding，
    // 所以窗口按钮↔切换按钮是 12+4=16px。
    let mut header = row![]
        .spacing(4.0) // Zed header .gap_1()：窗口按钮组的 12px 之外再叠 4px
        .align_y(Alignment::Center)
        .height(aa_ui_iced::platform_title_bar_height(16.0))
        // 设计上这是 Zed 底部栏搬到顶部，所以用底部栏 `p_1` = 左右各 4px，
        // 而不是 Zed 顶部 header 的 `pl/pr_1p5`（6px）。
        .padding(iced::Padding {
            // 有按钮组的一侧归 0：按钮组自己的 12px 顶上（与标题栏关闭侧边栏时一致）。
            left: if has_controls(button_layout, true) { 0.0 } else { 4.0 },
            right: 4.0,
            ..Default::default()
        });
    if let Some(map) = map_window_control {
        if let Some(controls) = controls_group(theme, &button_layout.left, map) {
            header = header.push(controls);
        }
    }
    let toggle = Rc::clone(&on_message);
    let search = Rc::clone(&on_message);
    header = header
        .push(
            IconButton::new(
                aa_icons::IconName::ThreadsSidebarLeftOpen,
                Some(toggle(SidebarMessage::Toggle)),
            )
            .icon_size(IconSize::Small)
            .into_element(theme),
        )

        .push(
            IconButton::new(aa_icons::IconName::MagnifyingGlass, Some(search(SidebarMessage::Search)))
                .icon_size(IconSize::Small)
                .into_element(theme),
        );
    // Add Project 放 header 最右端，用 Fill 推开，不挨左侧按钮（Zed bottom bar 同款图标）。
    let add_project = Rc::clone(&on_message);
    header = header
        .push(iced::widget::Space::new().width(Length::Fill))
        .push(
            aa_ui_iced::tooltip(
                theme,
                IconButton::new(
                    aa_icons::IconName::FolderAdd,
                    Some(add_project(SidebarMessage::AddProject)),
                )
                .icon_size(IconSize::Small)
                .into_element(theme),
                "Add Project",
            ),
        );
    // header 空白处也能拖窗口（和标题栏同款 mouse_area；里面的按钮会自己吃掉按下）。
    let drag = Rc::clone(&on_message);
    let zoom = Rc::clone(&on_message);
    let header = iced::widget::mouse_area(header)
        .on_press(drag(SidebarMessage::DragWindow))
        .on_double_click(zoom(SidebarMessage::WindowControl(WindowControl::Maximize)));

    // Zed `sidebar.rs:7653`：header 底部 1px border_b_1（有项目时），
    // 分隔 header 与下面线程列表。
    let header_rule = rule::horizontal(1.0).style(move |_| rule::Style {
        color: colors.border,
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
        snap: true,
    });

    // 横线紧贴 header 底部（Zed 的 border_b_1 零间距），间距放在横线下方。
    let mut list = column![header, header_rule].spacing(0);

    if state.groups.is_empty() {
        for thread in &state.threads {
            let selected = state.active.as_deref() == Some(thread.id.as_str());
            let id = thread.id.clone();
            let on_click = Rc::clone(&on_message);
            let mut item = ThreadItem::new(theme, "✦")
                .title(thread.title.clone())
                .status(thread.status)
                .selected(selected)
                .on_click(move || on_click(SidebarMessage::ActivateThread(id.clone())));
            if let Some(timestamp) = &thread.timestamp {
                item = item.timestamp(timestamp.clone());
            }
            list = list.push(container(item.into_element()).padding([0, 4]));
        }
    } else {
        for (index, group) in state.groups.iter().enumerate() {
            // Zed：非首个分组上方 1px 分隔线（render_list_entry 的 border_t_1）。
            if index > 0 {
                list = list.push(
                    rule::horizontal(1.0).style(move |_| rule::Style {
                        color: colors.border,
                        radius: 0.0.into(),
                        fill_mode: rule::FillMode::Full,
                        snap: true,
                    }),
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
                .on_press(move || on_group(SidebarMessage::ActivateProject(gid.clone())))
                .on_new(on_new(SidebarMessage::NewThreadInProject(new_id)))
                .on_more(on_more(SidebarMessage::ProjectMore(more_id)))
                .into_element();
            let header = iced::widget::mouse_area(header)
                .on_enter(on_enter(SidebarMessage::ProjectHovered(enter_id, true)))
                .on_exit(on_exit(SidebarMessage::ProjectHovered(exit_id, false)));
            list = list.push(header);
            if collapsed {
                continue;
            }
            if group.threads.is_empty() {
                // Zed：展开但无会话 → "No threads yet"（placeholder 色 + 圆点）。
                list = list.push(
                    container(row![
                        text("●").size(8).color(colors.icon_placeholder),
                        text("No threads yet").size(12).color(colors.text_placeholder),
                    ].spacing(7))
                    .padding(iced::Padding { top: 4.0, right: 8.0, bottom: 8.0, left: 8.0 }),
                );
                continue;
            }
            for thread in &group.threads {
                let selected = state.active.as_deref() == Some(thread.id.as_str());
                let id = thread.id.clone();
                let on_click = Rc::clone(&on_message);
                let mut item = ThreadItem::new(theme, "✦")
                    .title(format!("  {}", thread.title))
                    .status(thread.status)
                    .selected(selected)
                    .on_click(move || on_click(SidebarMessage::ActivateThread(id.clone())));
                if let Some(timestamp) = &thread.timestamp {
                    item = item.timestamp(timestamp.clone());
                }
                list = list.push(container(item.into_element()).padding(iced::Padding {
                    top: 0.0, right: 4.0, bottom: 0.0, left: 12.0,
                }));
            }
        }
    }

    // sidebar 占满窗口全高（含上面的 header），背景贯穿；靠主区一侧 1px 竖线。
    // Zed 用 `border_r_1`，iced Border 四面同宽，所以用 rule 当兄弟节点。
    let body = container(list)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(colors.surface_background.into()),
            ..container::Style::default()
        });

    // 竖线由 sidebar 自己画（gpui `border_r_1`），贯穿全高。
    // 拖拽手柄是 Stack overlay、不占布局空间（见 main.rs），只捕获鼠标。
    let separator = rule::vertical(1.0).style(move |_| rule::Style {
        color: colors.border,
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
        snap: true,
    });
    row![body, separator]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

impl Sidebar for ThreadSidebar {
    type Message = SidebarMessage;

    fn header_height(&self) -> f32 {
        aa_ui_iced::platform_title_bar_height(16.0)
    }

    fn view<'a>(
        &'a self,
        theme: &'a AppTheme,
        map_window_control: Option<&'a dyn Fn(WindowControl) -> Self::Message>,
    ) -> Element<'a, Self::Message> {
        view(self, theme, |message| message, map_window_control, &self.button_layout)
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
        sidebar.set_threads(vec![
            ThreadInfo::new("a", "First"),
            ThreadInfo::new("b", "Second"),
        ]);
        sidebar.activate("b".into());
        assert_eq!(sidebar.active(), Some("b"));
    }

    #[test]
    fn has_controls_tracks_button_layout_side() {
        let standard = WindowButtonLayout::linux_default();
        assert!(!has_controls(&standard, true));
        assert!(has_controls(&standard, false));
    }

    #[test]
    fn width_is_clamped() {
        let mut sidebar = ThreadSidebar::new();
        sidebar.set_width(Some(1.0));
        assert_eq!(sidebar.width(), THREADS_LIST_MIN_WIDTH);
        sidebar.set_width(Some(9999.0));
        assert_eq!(sidebar.width(), THREADS_LIST_MAX_WIDTH);
    }
}
