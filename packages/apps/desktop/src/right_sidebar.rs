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
use aa_ui_iced::{
    IconButton, IconSize, WindowButtonLayout, WindowControl, controls_group_with_padding,
};
use iced::widget::{button, container, row, rule, text};
use iced::{Alignment, Element, Length};
use workspace::Sidebar;

use crate::sidebar::SidebarMessage;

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
            b_dir
                .cmp(&a_dir)
                .then_with(|| a.file_name().to_string_lossy().to_lowercase()
                    .cmp(&b.file_name().to_string_lossy().to_lowercase()))
        });
        items
            .into_iter()
            .filter_map(|item| {
                let is_dir = item.file_type().map(|f| f.is_dir()).unwrap_or(false);
                let name = item.file_name().to_string_lossy().into_owned();
                let path = item.path();
                let children = if is_dir { walk(&path, depth + 1) } else { Vec::new() };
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

/// 当前面板显示什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum PanelContent {
    #[default]
    Placeholder,
    Project,
}

/// 右侧边栏应用状态（宽度之类归组件自己，见 `impl Sidebar`）。
#[derive(Debug)]
pub struct RightSidebar {
    width: f32,
    default_width: f32,
    button_layout: WindowButtonLayout,
    content: PanelContent,
    root_name: Option<String>,
    entries: Vec<Entry>,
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
            button_layout: WindowButtonLayout::read_from_system(),
            content: PanelContent::Placeholder,
            root_name: None,
            entries: Vec::new(),
        }
    }

    /// 宿主把设置里的窗口按钮布局注入进来（不能各自再读系统，否则与标题栏不一致）。
    pub fn set_button_layout(&mut self, layout: WindowButtonLayout) {
        self.button_layout = layout;
    }

    pub fn button_layout(&self) -> WindowButtonLayout {
        self.button_layout
    }

    /// Add Project 选完目录：记住根目录名和条目，切到项目面板。
    pub fn set_project(&mut self, root: &Path, entries: Vec<Entry>) {
        self.root_name = root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        self.entries = entries;
        self.content = PanelContent::Project;
    }

    /// 点 Project Panel 图标：切回项目面板（条目已加载）。
    pub fn show_project(&mut self) {
        self.content = PanelContent::Project;
    }

    pub fn toggle_entry(&mut self, path: &Path) {
        toggle_expanded(&mut self.entries, path);
    }
}

/// 渲染文件树的一层。`depth` 决定缩进。
fn render_entries<'a, Message: Clone + 'a>(
    entries: &'a [Entry],
    depth: usize,
    theme: &'a AppTheme,
    on_message: &Rc<dyn Fn(SidebarMessage) -> Message + 'a>,
) -> Vec<Element<'a, Message>> {
    let colors = theme.colors();
    let mut rows = Vec::new();
    for entry in entries {
        let label = if entry.is_dir {
            format!("{} {}", if entry.expanded { "▾" } else { "▸" }, entry.name)
        } else {
            format!("  {}", entry.name)
        };
        let message = on_message(SidebarMessage::ToggleEntry(entry.path.clone()));
        rows.push(
            button(text(label).size(13.).color(if entry.is_dir {
                colors.text
            } else {
                colors.text_muted
            }))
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
                text_color: colors.text,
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

/// 渲染整条右侧栏；复用左侧栏的消息类型。
pub fn view<'a, Message: Clone + 'a>(
    state: &'a RightSidebar,
    theme: &'a AppTheme,
    on_message: impl Fn(SidebarMessage) -> Message + 'a,
    map_window_control: Option<&'a dyn Fn(WindowControl) -> Message>,
    button_layout: &WindowButtonLayout,
) -> Element<'a, Message> {
    let on_message: Rc<dyn Fn(SidebarMessage) -> Message + 'a> = Rc::new(on_message);
    let colors = theme.colors();

    // 右侧栏 header 是左侧栏的镜像：Fill 推开 → 按钮 → 右窗口按钮组。
    // 设计上是 Zed 底部栏搬到顶部，左右各留 `p_1` = 4px（不是 header 的 6px）。
    let mut header = row![]
        .spacing(4.0) // Zed header .gap_1()：窗口按钮组的 12px 之外再叠 4px
        .align_y(Alignment::Center)
        .height(aa_ui_iced::platform_title_bar_height(16.0))
        .padding(iced::Padding {
            left: 4.0,
            // 有按钮组的一侧归 0：按钮组自己的 12px 顶上，和标题栏关闭侧边栏时同款。
            right: if button_layout.right.iter().any(Option::is_some) { 0.0 } else { 4.0 },
            ..Default::default()
        })
        .push(iced::widget::Space::new().width(Length::Fill));

    // Changes Panel 按钮（Diff 图标 = 上加号/下减号），放 Project Panel 左边。
    let changes = Rc::clone(&on_message);
    header = header.push(
        IconButton::new(
            aa_icons::IconName::Diff,
            Some(changes(SidebarMessage::ChangesPanel)),
        )
        .icon_size(IconSize::Small)
        .into_element(theme),
    );
    // Project Panel 按钮（Zed project_panel.rs:8302 用 FileTree 图标 + "Project Panel" tooltip）。
    let project_panel = Rc::clone(&on_message);
    header = header.push(
        IconButton::new(
            aa_icons::IconName::FileTree,
            Some(project_panel(SidebarMessage::ProjectPanel)),
        )
        .icon_size(IconSize::Small)
        .into_element(theme),
    );
    let toggle = Rc::clone(&on_message);
    header = header.push(
        IconButton::new(
            aa_icons::IconName::ThreadsSidebarRightOpen,
            Some(toggle(SidebarMessage::Toggle)),
        )
        .icon_size(IconSize::Small)
        .into_element(theme),
    );
    // Settings 放切换按钮右侧（Zed 底部栏同款位置）。
    let settings = Rc::clone(&on_message);
    header = header.push(
        IconButton::new(
            aa_icons::IconName::Settings,
            Some(settings(SidebarMessage::Settings)),
        )
        .icon_size(IconSize::Small)
        .into_element(theme),
    );
    if let Some(map) = map_window_control {
        if let Some(controls) = controls_group_with_padding(
            theme,
            &button_layout.right,
            map,
            iced::Padding {
                left: aa_ui_iced::CAPTION_GROUP_PADDING,
                right: aa_ui_iced::CAPTION_GROUP_PADDING,
                ..Default::default()
            },
        ) {
            header = header.push(controls);
        }
    }

    // header 空白处拖拽窗口（与标题栏同款；按钮自己吃掉按下事件）。
    let drag = Rc::clone(&on_message);
    let zoom = Rc::clone(&on_message);
    let header = iced::widget::mouse_area(header)
        .on_press(drag(SidebarMessage::DragWindow))
        .on_double_click(zoom(SidebarMessage::WindowControl(WindowControl::Maximize)));

    let header_rule = rule::horizontal(1.0).style(move |_| rule::Style {
        color: colors.border,
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
        snap: true,
    });

    let body: Element<'a, Message> = if state.content == PanelContent::Project {
        let mut column = iced::widget::column![];
        if let Some(name) = &state.root_name {
            column = column.push(
                container(text(name).size(13.).color(colors.text))
                    .padding(iced::Padding {
                        top: 6.0,
                        right: 8.0,
                        bottom: 6.0,
                        left: 8.0,
                    }),
            );
        }
        let rows = render_entries(&state.entries, 0, theme, &on_message);
        if rows.is_empty() {
            column = column.push(
                container(text("（空目录）").size(13.).color(colors.text_muted))
                    .padding([0, 8]),
            );
        }
        for row in rows {
            column = column.push(row);
        }
        container(column)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        container(text("右侧栏（待接入）").color(colors.text_muted))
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
        background: Some(colors.surface_background.into()),
        ..container::Style::default()
    });

    // 右侧栏的竖线在左边缘（Zed `border_l_1`），左侧栏在右边缘。
    let separator = rule::vertical(1.0).style(move |_| rule::Style {
        color: colors.border,
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
        snap: true,
    });
    row![separator, content]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

impl Sidebar for RightSidebar {
    type Message = SidebarMessage;

    fn header_height(&self) -> f32 {
        aa_ui_iced::platform_title_bar_height(16.0)
    }

    fn view<'a>(
        &'a self,
        theme: &'a AppTheme,
        map_window_control: Option<&'a dyn Fn(WindowControl) -> Self::Message>,
    ) -> Element<'a, Self::Message> {
        view(
            self,
            theme,
            |message| message,
            map_window_control,
            &self.button_layout,
        )
    }

    fn width(&self) -> f32 {
        self.width
    }

    fn set_width(&mut self, width: Option<f32>) {
        self.width = width
            .unwrap_or(self.default_width)
            .clamp(crate::sidebar::THREADS_LIST_MIN_WIDTH, crate::sidebar::THREADS_LIST_MAX_WIDTH);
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
}
