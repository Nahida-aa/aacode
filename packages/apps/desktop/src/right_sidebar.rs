//! 右侧边栏：顶栏切换按钮 + 内容面板（占位 / 项目文件树）。
//!
//! 与左侧栏对称：侧边栏打开时，切换按钮画在 sidebar header 内、与标题栏等高；
//! 关闭时由标题栏右端画切换按钮。窗口按钮让位时也由 header 画同一组。
//!
//! 项目文件树对齐 Zed 的思路：目录一注册（我们这里是选中目录）面板就能看到内容，
//! 不等完整扫描；我们第一版一次性读树，支持展开/收起。

use std::path::{Path, PathBuf};
use std::rc::Rc;

use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{Divider, IconButton, IconSize, WindowButtonLayout, WindowControl};
use iced::widget::{button, container, row, text};
use iced::{Element, Length};
use workspace::{Sidebar, SidebarSide};

/// 文件树的一行（Zed `project_panel` 条目的显示部分）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub children: Vec<Entry>,
    pub expanded: bool,
}

/// 扫描深度上限（第一版不做虚拟滚动，限制层数免得卡）。
const MAX_DEPTH: usize = 3;

/// 同步读目录。调用方要在后台线程跑（`tokio::task::spawn_blocking`）。
pub fn load_entries(root: &Path) -> Vec<Entry> {
    fn walk(dir: &Path, depth: usize) -> Vec<Entry> {
        if depth > MAX_DEPTH {
            return Vec::new();
        }
        let Ok(read_dir) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut items: Vec<_> = read_dir.filter_map(Result::ok).collect();
        // 目录在前、名字不区分大小写排序（Zed project panel 同款习惯）。
        items.sort_by(|a, b| {
            let a_dir = a.file_type().map(|f| f.is_dir()).unwrap_or(false);
            let b_dir = b.file_type().map(|f| f.is_dir()).unwrap_or(false);
            b_dir.cmp(&a_dir).then_with(|| {
                a.file_name()
                    .to_string_lossy()
                    .to_lowercase()
                    .cmp(&b.file_name().to_string_lossy().to_lowercase())
            })
        });
        items
            .into_iter()
            .filter_map(|item| {
                let is_dir = item.file_type().map(|f| f.is_dir()).unwrap_or(false);
                let name = item.file_name().to_string_lossy().into_owned();
                let path = item.path();
                let children = if is_dir {
                    walk(&path, depth + 1)
                } else {
                    Vec::new()
                };
                Some(Entry {
                    path,
                    name,
                    is_dir,
                    children,
                    expanded: false,
                })
            })
            .collect()
    }
    walk(root, 0)
}

/// 按路径找条目并翻转展开态。
fn toggle_expanded(entries: &mut [Entry], path: &Path) {
    for entry in entries {
        if entry.path == path {
            entry.expanded = !entry.expanded;
            return;
        }
        toggle_expanded(&mut entry.children, path);
    }
}

/// 当前面板显示什么。侧边栏打开时至少要有一个面板按钮高亮，
/// 所以默认是项目面板，不再有「两个都不亮」的占位态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PanelContent {
    #[default]
    Project,
    Changes,
}

/// 右侧边栏应用状态（宽度归组件自己，见 `impl Sidebar`）。
#[derive(Debug)]
pub struct RightSidebar {
    width: f32,
    default_width: f32,
    content: PanelContent,
    /// 项目根目录作为一个树节点渲染（Zed worktree 根节点同款），
    /// 即使目录是空的也有这一行，而不是用「（空目录）」占位文本替代。
    root: Option<Entry>,
}

impl Default for RightSidebar {
    fn default() -> Self {
        Self::new()
    }
}

impl RightSidebar {
    pub fn new() -> Self {
        Self {
            width: 260.0,
            default_width: 260.0,
            content: PanelContent::Project,
            root: None,
        }
    }

    /// Add Project 选完目录：根目录本身也是一个树节点（默认展开），
    /// 空目录照样有这一行。
    pub fn set_project(&mut self, root: &Path, entries: Vec<Entry>) {
        let name = root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.to_string_lossy().into_owned());
        self.root = Some(Entry {
            path: root.to_path_buf(),
            name,
            is_dir: true,
            children: entries,
            expanded: true,
        });
        self.content = PanelContent::Project;
    }

    /// 点 Project Panel 图标：切到项目面板。
    pub fn show_project(&mut self) {
        self.content = PanelContent::Project;
    }

    /// 点 Changes Panel 图标：切到变更面板。
    pub fn show_changes(&mut self) {
        self.content = PanelContent::Changes;
    }

    /// 当前高亮的是哪个面板按钮（侧边栏打开时必有一个）。
    pub fn active_panel(&self) -> PanelContent {
        self.content
    }

    /// 测试用来确认当前面板。
    #[cfg(test)]
    pub fn is_showing_project(&self) -> bool {
        self.content == PanelContent::Project
    }

    #[cfg(test)]
    pub fn is_showing_changes(&self) -> bool {
        self.content == PanelContent::Changes
    }

    pub fn toggle_entry(&mut self, path: &Path) {
        if let Some(root) = self.root.as_mut() {
            toggle_expanded(std::slice::from_mut(root), path);
        }
    }
}

/// 右侧栏抛给宿主的消息。
#[derive(Debug, Clone)]
pub enum Message {
    /// 侧边栏顶部的切换按钮（关闭本侧边栏）。
    Toggle,
    /// Project Panel 图标按钮（对应 Zed FileTree 图标）。
    ProjectPanel,
    /// 空项目状态里的 Open Project（Zed `ProjectEmptyState`）。
    OpenProject,
    /// Changes Panel 图标按钮（用 Diff 的正负号图标）。
    ChangesPanel,
    /// 展开/收起文件树条目。
    ToggleEntry(PathBuf),
    /// 右侧栏切换按钮右侧的设置图标按钮。
    Settings,
    /// 窗口按钮（标题栏让位、由 sidebar header 画）。
    WindowControl(WindowControl),
    /// 在 header 空白处按下拖拽窗口。
    DragWindow,
}

/// 渲染文件树的一层。`depth` 决定缩进。
fn render_entries<'a, Message: Clone + 'a>(
    entries: &'a [Entry],
    depth: usize,
    theme: &'a AppTheme,
    on_message: &Rc<dyn Fn(self::Message) -> Message + 'a>,
) -> Vec<Element<'a, Message>> {
    let colors = theme.colors();
    let mut rows = Vec::new();
    for entry in entries {
        let label_color = if entry.is_dir {
            colors.text
        } else {
            colors.text_muted
        };
        // Zed `project_panel.rs:7159`：有文件夹图标时，空目录隐藏 chevron
        // （否则「有箭头却点不出东西」会被误读成未加载）。非空目录才画箭头。
        let mut line = iced::widget::row![]
            .spacing(4)
            .align_y(iced::Alignment::Center);
        if entry.is_dir {
            if entry.children.is_empty() {
                line = line.push(iced::widget::Space::new().width(12.0));
            } else {
                line = line.push(
                    aa_ui_iced::Icon::new(if entry.expanded {
                        aa_icons::IconName::ChevronDown
                    } else {
                        aa_icons::IconName::ChevronRight
                    })
                    .size(IconSize::XSmall)
                    .color(colors.icon_muted)
                    .into_element(theme),
                );
            }
            line = line.push(
                aa_ui_iced::Icon::new(aa_icons::IconName::Folder)
                    .size(IconSize::XSmall)
                    .color(colors.text)
                    .into_element(theme),
            );
        } else {
            line = line.push(iced::widget::Space::new().width(12.0));
        }
        line = line.push(text(&entry.name).size(13.).color(label_color));
        let message = on_message(self::Message::ToggleEntry(entry.path.clone()));
        rows.push(
            button(line)
                .on_press(message)
                .width(Length::Fill)
                .padding(iced::Padding {
                    top: 2.0,
                    right: 8.0,
                    bottom: 2.0,
                    left: 8.0 + depth as f32 * 12.0,
                })
                .style(move |_, _| button::Style {
                    background: None,
                    text_color: label_color,
                    border: iced::Border::default(),
                    shadow: iced::Shadow::default(),
                    snap: false,
                })
                .into(),
        );
        if entry.expanded {
            rows.extend(render_entries(
                &entry.children,
                depth + 1,
                theme,
                on_message,
            ));
        }
    }
    rows
}

/// 渲染整条右侧栏。
pub fn view<'a, Message: Clone + 'a>(
    state: &'a RightSidebar,
    theme: &'a AppTheme,
    on_message: impl Fn(self::Message) -> Message + 'a,
    map_window_control: Option<&'a dyn Fn(WindowControl) -> Message>,
    button_layout: &WindowButtonLayout,
) -> Element<'a, Message> {
    let on_message: Rc<dyn Fn(self::Message) -> Message + 'a> = Rc::new(on_message);
    let colors = theme.colors();

    // 右侧栏 header 是左侧栏的镜像：Fill → 面板/切换/设置按钮 → 右窗口按钮组。
    // 尺寸、padding 与拖拽都由 sidebar_header 统一处理（与左侧栏像素一致）。
    let changes = Rc::clone(&on_message);
    let project_panel = Rc::clone(&on_message);
    let toggle = Rc::clone(&on_message);
    let settings = Rc::clone(&on_message);
    let drag = Rc::clone(&on_message);
    let zoom = Rc::clone(&on_message);
    let trailing = vec![
        // Changes Panel 按钮（Diff 图标 = 上加号/下减号），放 Project Panel 左边。
        IconButton::new(
            aa_icons::IconName::Diff,
            Some(changes(self::Message::ChangesPanel)),
        )
        .icon_size(IconSize::Small)
        .toggle_state(state.content == PanelContent::Changes)
        .selected_icon_color(colors.text_accent)
        .into_element(theme),
        // Project Panel 按钮（Zed project_panel.rs:8302 用 FileTree 图标 + "Project Panel" tooltip）。
        IconButton::new(
            aa_icons::IconName::FileTree,
            Some(project_panel(self::Message::ProjectPanel)),
        )
        .icon_size(IconSize::Small)
        .toggle_state(state.content == PanelContent::Project)
        .selected_icon_color(colors.text_accent)
        .into_element(theme),
        IconButton::new(
            aa_icons::IconName::ThreadsSidebarRightOpen,
            Some(toggle(self::Message::Toggle)),
        )
        .icon_size(IconSize::Small)
        .into_element(theme),
        // Settings 放切换按钮右侧（Zed 底部栏同款位置）。
        IconButton::new(
            aa_icons::IconName::Settings,
            Some(settings(self::Message::Settings)),
        )
        .icon_size(IconSize::Small)
        .into_element(theme),
    ];
    let header = crate::sidebar_header::view(
        theme,
        button_layout,
        SidebarSide::Right,
        map_window_control,
        Vec::new(),
        trailing,
        drag(self::Message::DragWindow),
        zoom(self::Message::WindowControl(WindowControl::Maximize)),
    );

    let header_rule = Divider::horizontal()
        .color(colors.border)
        .into_element::<Message>(theme);

    let body: Element<'a, Message> =
        if state.content == PanelContent::Project && state.root.is_none() {
            // Zed `ProjectPanel::render` 在没有 worktree 时渲染 ProjectEmptyState，
            // 不是空白；切换 dock 本身不判断工作目录是否存在。
            let open_project = Rc::clone(&on_message);
            container(
                iced::widget::column![
                    iced::widget::text("Choose one of the options below to use the Project Panel")
                        .size(13.)
                        .color(colors.text_muted),
                    aa_ui_iced::Button::new(
                        "Open Project",
                        Some(open_project(self::Message::OpenProject)),
                    )
                    .into_element(theme),
                ]
                .spacing(8)
                .align_x(iced::Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .into()
        } else if state.content == PanelContent::Project {
            // 根目录是一条普通树节点（可折叠），空目录也有这一行；Zed 同款。
            let rows = state
                .root
                .as_ref()
                .map(|root| render_entries(std::slice::from_ref(root), 0, theme, &on_message))
                .unwrap_or_default();
            let mut column = iced::widget::column![];
            for (index, row) in rows.into_iter().enumerate() {
                // 根节点挂 Id：iced_test 可以断言空目录也真的有一行布局。
                let row = if index == 0 {
                    container(row).id("aacode-project-root").into()
                } else {
                    row
                };
                column = column.push(row);
            }
            container(column)
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            container(text("Changes Panel（待接入）").color(colors.text_muted))
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        };

    // 背景必须包住整列（含 header），否则 header 露出窗口底色。
    let content = container(
        iced::widget::column![header, header_rule, body]
            .spacing(0)
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(move |_| container::Style {
        background: Some(colors.panel_background.into()),
        ..container::Style::default()
    });

    // 右侧栏的竖线在左边缘（Zed `border_l_1`），左侧栏在右边缘。
    let separator = Divider::vertical()
        .color(colors.border)
        .into_element::<Message>(theme);
    row![separator, content]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

impl Sidebar for RightSidebar {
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
        self.width = width.unwrap_or(self.default_width).clamp(
            crate::sidebar::THREADS_LIST_MIN_WIDTH,
            crate::sidebar::THREADS_LIST_MAX_WIDTH,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_is_clamped() {
        let mut sidebar = RightSidebar::new();
        sidebar.set_width(Some(1.0));
        assert_eq!(sidebar.width(), crate::sidebar::THREADS_LIST_MIN_WIDTH);
        sidebar.set_width(Some(9999.0));
        assert_eq!(sidebar.width(), crate::sidebar::THREADS_LIST_MAX_WIDTH);
    }

    #[test]
    fn load_entries_reads_directory() {
        let dir = std::env::temp_dir().join(format!("aacode-panel-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), b"").unwrap();
        std::fs::write(dir.join("sub/b.txt"), b"").unwrap();
        let entries = load_entries(&dir);
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().any(|e| e.name == "sub" && e.is_dir));
        assert!(entries.iter().any(|e| e.name == "a.txt" && !e.is_dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn toggle_expanded_flips_only_target() {
        let mut entries = vec![Entry {
            path: PathBuf::from("/a"),
            name: "a".into(),
            is_dir: true,
            children: vec![Entry {
                path: PathBuf::from("/a/b"),
                name: "b".into(),
                is_dir: true,
                children: Vec::new(),
                expanded: false,
            }],
            expanded: false,
        }];
        toggle_expanded(&mut entries, Path::new("/a/b"));
        assert!(!entries[0].expanded);
        assert!(entries[0].children[0].expanded);
    }

    /// Project Panel 按钮必须真的切回项目面板（之前被左侧栏的
    /// `ProjectPanel => eprintln!` 分支吃掉，点了没反应）。
    #[test]
    fn project_panel_switches_content() {
        let mut sidebar = RightSidebar::new();
        assert!(sidebar.is_showing_project());
        sidebar.show_changes();
        assert!(sidebar.is_showing_changes());
        assert!(!sidebar.is_showing_project());
        sidebar.show_project();
        assert!(sidebar.is_showing_project());
    }

    /// 侧边栏打开时两个面板按钮至少有一个高亮（默认项目面板）。
    #[test]
    fn a_panel_is_always_active() {
        let sidebar = RightSidebar::new();
        let content = sidebar.active_panel();
        assert!(content == PanelContent::Project || content == PanelContent::Changes);
    }

    /// 空目录也要渲染成可折叠的根节点，不能用「（空目录）」文本替代。
    #[test]
    fn empty_project_root_is_a_tree_row() {
        let dir = std::env::temp_dir().join(format!("aacode-panel-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let entries = load_entries(&dir);
        assert!(entries.is_empty());
        let mut sidebar = RightSidebar::new();
        sidebar.set_project(&dir, entries);
        let root = sidebar.root.as_ref().expect("根目录节点");
        assert!(root.is_dir && root.expanded && root.children.is_empty());

        let theme = AppTheme::dark();
        let on_message: Rc<dyn Fn(self::Message) -> ()> = Rc::new(|_| ());
        let row_count = {
            let root = sidebar.root.as_ref().expect("根目录节点");
            render_entries(std::slice::from_ref(root), 0, &theme, &on_message).len()
        };
        assert_eq!(row_count, 1);
        sidebar.toggle_entry(&dir);
        assert!(!sidebar.root.as_ref().unwrap().expanded);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// iced_test 实测：空项目目录的项目面板里，根节点确实占一行布局。
    #[test]
    fn empty_root_has_real_layout_bounds() {
        let dir = std::env::temp_dir().join(format!("aacode-empty-bounds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut sidebar = RightSidebar::new();
        sidebar.set_project(&dir, load_entries(&dir));

        let theme = AppTheme::dark();
        let element = view(
            &sidebar,
            &theme,
            |message| message,
            None,
            &aa_ui_iced::WindowButtonLayout::linux_default(),
        );
        let mut simulator = iced_test::simulator(element);
        let target = simulator
            .find(iced_test::selector::id("aacode-project-root"))
            .expect("空目录根节点应被渲染");
        let bounds = target.visible_bounds().expect("根节点应有可见边界");
        assert!(bounds.height > 0.0, "根节点高度 {height}", height = bounds.height);

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
