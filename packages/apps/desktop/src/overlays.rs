//! 浮层：Add Project / 连接 server / "New Thread In…" 菜单。
//!
//! 统一归属：菜单的位置、搜索文本、子菜单展开态都是宿主状态；菜单内容在
//! `view` 里由这些数据构造。组件只发「打开/关闭/选中」意图。

use iced::widget::Widget;
use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{
    ButtonLike, ContextMenu, ContextMenuEntry, PopoverAnchor, PopoverMenuBase,
};
use iced::widget::{button, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Element, Length, Task};

use crate::app::{App, Message as AppMessage};

/// 项目行 `···` 弹出的菜单（Zed `project-header-more`）。
///
/// 现在只有一项「Remove Project」：删的是 server 侧登记的项目（不动磁盘目录），
/// 列表随后由壳流 `project.removed` 更新——客户端不做乐观删除。
#[derive(Debug, Clone)]
pub struct ProjectMoreMenu {
    /// 菜单所属项目。
    pub project_id: String,
    /// 菜单本体（位置 + 条目都在里面）。
    pub menu: ContextMenu<Message>,
}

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
    /// 项目所在仓库摘要。Zed 在 `project.repositories(cx).is_empty()` 时
    /// 连分隔线和 worktree 子菜单都不画，所以这里要在打开菜单时算好。
    pub repository: Option<aacode_contracts::RepositorySummary>,
    /// `Create New Worktree…` 子菜单左上角；None = 未展开。
    pub worktree_menu: Option<iced::Point>,
}

/// `Create New Worktree…` 的命名弹层：名字同时用作目录名与分支名。
#[derive(Debug, Clone, PartialEq)]
pub struct WorktreeDialog {
    /// 弹层位置（继承主菜单锚点）。
    pub anchor: iced::Point,
    pub project_id: String,
    /// 依据分支（子菜单里点的 `Based on {branch}`）。
    pub base_branch: String,
    /// 输入中的 worktree 名。
    pub name: String,
    /// 所在仓库，用来提示目标目录。
    pub repository: aacode_contracts::RepositorySummary,
}

/// 菜单宽度（Zed `CONTEXT_MENU_MIN_WIDTH`）。
const NEW_THREAD_MENU_WIDTH: f32 = 200.0;
/// 菜单条目行高：Zed 14px 字号 × Comfortable 行高 1.618 ≈ 23px。
const NEW_THREAD_MENU_ITEM_HEIGHT: f32 = 23.0;
/// 菜单/子菜单贴窗口边缘时的最小留白（Zed `snap_to_window_with_margin(8)`）。
const NEW_THREAD_MENU_MARGIN: f32 = 8.0;

/// Import Threads 浮层：左栏竖直 tabs 列 agent（provider），右栏是该 agent 可导入的会话。
///
/// 对齐 t3code 设置页 Providers 的 master-detail：左边一行一个 provider（选中高亮），
/// 右边是它自己的内容——那里是配置面板与 ACP 原生会话，这里是待导入的会话列表。
#[derive(Debug)]
pub struct ImportMenu {
    /// 浮层锚点（复用触发按钮的右下角）。
    pub anchor: iced::Point,
    /// 当前 tab 的 agent 名。
    pub selected: String,
    /// 已经拉到的会话（多个 agent 混在一起，按 `agent` 过滤）。
    pub sessions: Vec<acp_types::DiscoveredAgentSession>,
    /// 正在为哪些 agent 拉会话。用集合而不是单个槽位：切 tab 不该把别人的请求卡住，
    /// 应答按 `session.agent`（空批时按这里的队首）认领。
    pub pending: Vec<String>,
    /// 已经拉过会话的 agent：切回旧 tab 不再请求。
    pub loaded: Vec<String>,
}

/// 应用状态：所有菜单的锚点与输入。
#[derive(Debug, Default)]
pub struct Overlays {
    /// Add Project popover 的位置与搜索文本。
    pub project_menu: Option<iced::Point>,
    pub project_search: String,
    /// Add Project → Import Threads 弹出的浮层。
    pub import_menu: Option<ImportMenu>,
    /// 项目头 `+` 的 "New Thread In…" 菜单。
    pub new_thread_menu: Option<NewThreadMenu>,
    /// 项目行 `···` 的菜单。
    pub project_more_menu: Option<ProjectMoreMenu>,
    /// `Create New Worktree…` 的命名弹层。
    pub worktree_dialog: Option<WorktreeDialog>,
    /// 连接 server 的浮层锚点。
    pub connect_menu: Option<iced::Point>,
}

#[derive(Debug, Clone)]
pub enum Message {
    OpenProjectMenu,
    DismissProjectMenu,
    /// Add Project 菜单里的 New Thread：打开 "New Thread In…" 菜单（复用项目头 `+`）。
    NewThreadFromAddProject,
    ProjectSearch(String),
    /// 导入 agent 侧的既有会话：先拉选中 agent 的会话列表（`ImportMenu`）。
    ImportThreads,
    /// 导入浮层里切 agent（左栏竖直 tabs）。
    ImportSelectAgent(String),
    /// 导入浮层里确认：导入当前 agent 的全部会话。
    ImportConfirm,
    DismissImportMenu,
    OpenConnectMenu,
    DismissConnectMenu,
    NewThreadMenuCreate,
    NewThreadMenuWorktreeHover,
    /// 子菜单里的 `Based on {branch}`：打开命名弹层。
    NewThreadMenuWorktreeTarget(String),
    WorktreeNameChanged(String),
    WorktreeNameSubmit,
    DismissWorktreeDialog,
    DismissNewThreadMenu,
    /// 项目行 `···`：弹出该项目的菜单。
    ProjectMore(String),
    /// 项目行菜单里的「Remove Project」：发 `ProjectRemove`，等壳流摘掉这一行。
    RemoveProject(String),
    DismissProjectMore,
    /// Add Project 的「Recently Opened」里点了某条：按路径重新登记（server 侧是重开）。
    OpenRecentProject(String),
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
                // 「Recently Opened」= server 登记的全部项目减去当前打开的，
                // 每次打开 popover 拉一次（移除/新加都可能改变它）。
                self.refresh_project_picker();
                Task::none()
            }
            Message::NewThreadFromAddProject => {
                // 侧边栏不再按项目分组：新线程入口统一走 Add Project 菜单。
                // 用当前项目；没有则用第一个已打开项目。
                let project_id = self
                    .projects
                    .current
                    .clone()
                    .or_else(|| self.projects.list.first().map(|project| project.id.clone()));
                let Some(project_id) = project_id else {
                    return Task::none();
                };
                self.open_new_thread_menu(project_id);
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
            Message::ImportThreads => {
                self.overlays.project_menu = None;
                // 导入是 server 侧动作：没连上就别给「正在导入」的假反馈。
                if self.connection.server.is_none() {
                    return self.show_error_toast("未连接 server，无法导入会话");
                }
                // 左栏列出 server 配置里的全部 provider，默认选第一个能用的。
                let agents = self.projection.server_config().agents();
                let first = agents
                    .iter()
                    .find(|agent| agent.status == acp_types::AgentStatus::Ready)
                    .or_else(|| agents.first())
                    .map(|agent| agent.name.clone());
                let Some(first) = first else {
                    return self.show_error_toast("server 上还没有 provider，无法导入会话");
                };
                let center = self
                    .chrome
                    .last_cursor
                    .unwrap_or(iced::Point::new(80.0, 40.0));
                self.overlays.import_menu = Some(ImportMenu {
                    anchor: iced::Point::new(center.x + 11.0, center.y + 11.0),
                    selected: first.clone(),
                    sessions: Vec::new(),
                    pending: vec![first.clone()],
                    loaded: Vec::new(),
                });
                // 一次只问一个 agent：`AgentListSessions` 里任一 agent 失败会让整次调用失败。
                self.send_method(aacode_contracts::ClientMethod::AgentListSessions(
                    aacode_contracts::AgentListSessionsRequest {
                        agents: vec![first],
                    },
                ));
                Task::none()
            }
            Message::ImportSelectAgent(agent) => {
                let Some(menu) = self.overlays.import_menu.as_mut() else {
                    return Task::none();
                };
                menu.selected = agent.clone();
                // 拉过的不再问；正在拉的不重复问（同一 agent 的应答会落到它自己的分组里）。
                if menu.loaded.contains(&agent) || menu.pending.contains(&agent) {
                    return Task::none();
                }
                menu.pending.push(agent.clone());
                self.send_method(aacode_contracts::ClientMethod::AgentListSessions(
                    aacode_contracts::AgentListSessionsRequest {
                        agents: vec![agent],
                    },
                ));
                Task::none()
            }
            Message::ImportConfirm => {
                let Some(menu) = self.overlays.import_menu.take() else {
                    return Task::none();
                };
                // `session_ids` 为空 = 该 agent 的全部会话；项目由 server 按会话 cwd 自动建。
                self.send_method(aacode_contracts::ClientMethod::ThreadImport(
                    aacode_contracts::ThreadImportRequest {
                        selections: vec![acp_types::ImportSelection {
                            agent: menu.selected.clone(),
                            session_ids: Vec::new(),
                        }],
                    },
                ));
                self.show_status_toast(aa_ui_iced::Toast::new(format!(
                    "正在导入 {} 的会话…",
                    menu.selected
                )))
            }
            Message::DismissImportMenu => {
                self.overlays.import_menu = None;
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
                // `+` New Thread：选中项目后进草稿，首条消息发送时才建线程。
                Some(menu) => self.new_thread(menu.project_id),
                None => Task::none(),
            },
            Message::NewThreadMenuWorktreeHover => {
                self.show_new_thread_worktree_menu();
                Task::none()
            }
            Message::NewThreadMenuWorktreeTarget(base_branch) => {
                let Some(menu) = self.overlays.new_thread_menu.take() else {
                    return Task::none();
                };
                let Some(repository) = menu.repository else {
                    return self.show_error_toast("项目不在 git 仓库内".to_owned());
                };
                self.overlays.worktree_dialog = Some(WorktreeDialog {
                    anchor: menu.anchor,
                    project_id: menu.project_id,
                    base_branch,
                    name: String::new(),
                    repository,
                });
                // 打开就把焦点放进输入框（Zed 的命名弹层同样自动聚焦）。
                iced::widget::operation::focus::<AppMessage>(worktree_name_input_id())
            }
            Message::WorktreeNameChanged(value) => {
                if let Some(dialog) = self.overlays.worktree_dialog.as_mut() {
                    dialog.name = value;
                }
                Task::none()
            }
            Message::WorktreeNameSubmit => {
                let Some(dialog) = self.overlays.worktree_dialog.as_ref() else {
                    return Task::none();
                };
                let name = dialog.name.trim().to_owned();
                if name.is_empty() {
                    return self.show_error_toast("worktree 名不能为空".to_owned());
                }
                let Some(session) = &self.connection.server else {
                    return self.show_error_toast("未连接 server，无法创建 worktree".to_owned());
                };
                let _ = session
                    .outgoing
                    .send(aacode_contracts::ClientMethod::WorktreeCreate(
                        aacode_contracts::WorktreeCreateRequest {
                            project_id: dialog.project_id.clone(),
                            name: name.clone(),
                            base_branch: dialog.base_branch.clone(),
                        },
                    ));
                self.overlays.worktree_dialog = None;
                self.connection.status = format!("正在创建 worktree {name}…");
                Task::none()
            }
            Message::DismissWorktreeDialog => {
                self.overlays.worktree_dialog = None;
                Task::none()
            }
            Message::DismissNewThreadMenu => {
                self.overlays.new_thread_menu = None;
                Task::none()
            }
            Message::ProjectMore(project_id) => {
                // 与 `+` 同款锚点：last_cursor ≈ 按钮中心，+11 得到右下角。
                let center = self
                    .chrome
                    .last_cursor
                    .unwrap_or(iced::Point::new(80.0, 40.0));
                let position = iced::Point::new(center.x + 11.0, center.y + 11.0);
                // 现在只有一条：移除项目（对齐 Zed 项目菜单的 `Remove`，删的是
                // server 侧登记，不是磁盘目录）。
                let menu = ContextMenu::new(position).entry(
                    ContextMenuEntry::new("Remove Project")
                        .on_press(Message::RemoveProject(project_id.clone())),
                );
                self.overlays.project_more_menu = Some(ProjectMoreMenu { project_id, menu });
                Task::none()
            }
            Message::RemoveProject(project_id) => {
                self.overlays.project_more_menu = None;
                // 未连接时别给假反馈：项目表归 server 管，本地删不掉。
                if self.connection.server.is_none() {
                    return self.show_error_toast("未连接 server，无法移除项目");
                }
                self.send_method(aacode_contracts::ClientMethod::ProjectRemove(
                    aacode_contracts::ProjectRemoveRequest { id: project_id },
                ));
                Task::none()
            }
            Message::DismissProjectMore => {
                self.overlays.project_more_menu = None;
                Task::none()
            }
            Message::OpenRecentProject(path) => {
                self.overlays.project_menu = None;
                // 重新打开走 `ProjectAdd`：server 按 path 找回原记录并置 opened，
                // 客户端不自己往列表里塞（否则会和壳流打架）。
                if self.connection.server.is_none() {
                    return self.show_error_toast("未连接 server，无法打开项目");
                }
                // 壳流随后的 `project.updated` 认领这个路径并把项目切为当前。
                self.projects.adding = Some(path.clone());
                self.send_method(aacode_contracts::ClientMethod::ProjectAdd(
                    aacode_contracts::ProjectAddRequest { path, title: None },
                ));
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
        let repository = self
            .projects
            .list
            .iter()
            .find(|project| project.id == project_id)
            .and_then(|project| project.repository.clone());
        self.overlays.new_thread_menu = Some(NewThreadMenu {
            anchor: iced::Point::new(center.x + 11.0, center.y + 11.0),
            project_id,
            repository,
            worktree_menu: None,
        });
    }

    /// 展开 `Create New Worktree…` 子菜单：贴主菜单右侧、与悬停行顶部对齐。
    fn show_new_thread_worktree_menu(&mut self) {
        let viewport = self.chrome.viewport;
        let Some(menu) = self.overlays.new_thread_menu.as_mut() else {
            return;
        };
        // 菜单里没有 worktree 项时（非 git 项目）不会收到 hover，这里再兜一层。
        if menu.repository.is_none() || menu.worktree_menu.is_some() {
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
            stack = stack.push(
                PopoverMenuBase::new(
                    position,
                    connect_popover_content(
                        &self.connection.remote_host,
                        &self.connection.remote_code,
                    ),
                )
                .anchor(PopoverAnchor::TopRight)
                .offset(iced::Vector::new(-4.0, 4.0))
                .min_width(300.0)
                .widget_chrome(
                    &self.theme_palette,
                    AppMessage::Overlays(Message::DismissConnectMenu),
                ),
            );
        }
        if let Some(position) = self.overlays.project_menu {
            let content = project_popover_content(self);
            // Zed Add Project：浮层 TopRight 贴在按钮 BottomRight 的 (-4,+4) 处。
            // 按钮在窗口下半屏时 PopoverMenu 会自动沿垂直轴翻成 BottomRight，
            // 向上弹出（对应 Zed anchored 的顶部溢出翻转）。
            stack = stack.push(
                PopoverMenuBase::new(position, content)
                    .anchor(PopoverAnchor::TopRight)
                    .offset(iced::Vector::new(-4.0, 4.0))
                    // Zed Picker 的 elevation_3 容器无 padding，分隔线贴边全宽。
                    .p(0.0)
                    .min_width(288.0)
                    .widget_chrome(
                        &self.theme_palette,
                        AppMessage::Overlays(Message::DismissProjectMenu),
                    ),
            );
        }
        if let Some(menu) = &self.overlays.import_menu {
            stack = stack.push(
                PopoverMenuBase::new(menu.anchor, import_menu_content(self, menu))
                    .anchor(PopoverAnchor::TopRight)
                    .offset(iced::Vector::new(-4.0, 4.0))
                    .min_width(560.0)
                    .widget_chrome(
                        &self.theme_palette,
                        AppMessage::Overlays(Message::DismissImportMenu),
                    ),
            );
        }
        if let Some(dialog) = &self.overlays.worktree_dialog {
            stack = stack.push(
                PopoverMenuBase::new(
                    dialog.anchor,
                    worktree_dialog_content(&self.theme_palette, dialog),
                )
                .anchor(PopoverAnchor::TopRight)
                .offset(iced::Vector::new(0.0, 1.0))
                .min_width(300.0)
                .widget_chrome(
                    &self.theme_palette,
                    AppMessage::Overlays(Message::DismissWorktreeDialog),
                ),
            );
        }
        if let Some(menu) = &self.overlays.new_thread_menu {
            let project = self
                .projects
                .list
                .iter()
                .find(|project| project.id == menu.project_id);
            let is_active = self.projects.current.as_deref() == Some(menu.project_id.as_str());
            stack = stack.push(new_thread_menu_overlay(
                &self.theme_palette,
                self.chrome.viewport,
                menu,
                project,
                is_active,
            ));
        }
        if let Some(menu) = &self.overlays.project_more_menu {
            stack = stack.push(
                menu.menu
                    .overlay(&self.theme_palette, Message::DismissProjectMore)
                    .map(AppMessage::Overlays)
                    .boxed(),
            );
        }
        stack.boxed()
    }
}

/// Add Project popover 的三段内容：搜索框 / Recently Opened / 底部按钮。
/// 对应 Zed `SidebarRecentProjects::render`（`sidebar_recent_projects.rs:106`）。
fn project_popover_content(app: &App) -> Element<'_, AppMessage> {
    let theme = &app.theme_palette;
    let colors = theme.colors();
    let search = app.overlays.project_search.as_str();

    // 1. 搜索框：Zed picker 的 editor 无边框、14px UI 字号、h_9(36px) px_2p5(10px)。
    //    placeholder 用 text_placeholder（不是 text_muted，暗色主题下两者不同色）。
    let search_box = text_input("Search projects…", search)
        .on_input(|value| AppMessage::Overlays(Message::ProjectSearch(value)))
        .size(14.0)
        .padding(iced::Padding {
            top: aa_ui_iced::px(2.0),    // Zed h_9 内垂直留白
            right: aa_ui_iced::px(2.5),  // Zed px_2p5
            bottom: aa_ui_iced::px(2.0),
            left: aa_ui_iced::px(2.5),
        })
        .style(move |_theme, _status| iced::widget::text_input::Style {
            background: iced::Background::Color(iced::Color::TRANSPARENT),
            border: iced::Border {
                width: 0.0,
                ..Default::default()
            },
            placeholder: colors.text_placeholder,
            value: colors.text,
            selection: colors.text,
        });
    let search_box = container(search_box)
        .id(iced::widget::Id::new("project-search-box"))
        .height(aa_ui_iced::px(9.0)) // Zed h_9
        .align_y(Alignment::Center);

    // Zed `render_editor`（picker/render.rs:96）：editor 在 Start 位置时，
    // 后面接一条 `Divider::horizontal()`，默认色 BorderVariant。
    let divider = aa_ui_iced::Divider::horizontal()
        .color(colors.border_variant)
        .into_element::<AppMessage>(theme);

    // 2. Recently Opened：server 登记过、但当前不在侧边栏里的项目。
    //    「移除项目」只是关闭，所以这里能把它放回来（对齐 Zed 的 recent projects）。
    //    空列表状态的文案见 sidebar_recent_projects.rs:288。
    let open_ids: std::collections::HashSet<&str> = app
        .projects
        .list
        .iter()
        .map(|project| project.id.as_str())
        .collect();
    let query = search.trim().to_lowercase();
    let has_candidates = app
        .projects
        .recent
        .iter()
        .any(|project| !open_ids.contains(project.id.as_str()));
    let recent: Vec<&aacode_contracts::Project> = app
        .projects
        .recent
        .iter()
        .filter(|project| !open_ids.contains(project.id.as_str()))
        .filter(|project| {
            query.is_empty()
                || project.title.to_lowercase().contains(&query)
                || project.path.to_lowercase().contains(&query)
        })
        .collect();
    let recent: Element<'_, AppMessage> = if app.connection.server.is_none() {
        // 项目只能由 server 登记（对齐 t3code：未连接时不给「加项目」的路），
        // 这里直接说清楚原因，别让用户点开目录框才被拒。
        recent_hint("Connect to a server to open projects", theme)
    } else if recent.is_empty() {
        // Zed `no_matches_text`：有候选但搜索无结果显示 "No matches"；
        // 完全没有 recent 项目时才显示 "Recently opened projects will show up here"。
        if has_candidates && !query.is_empty() {
            recent_hint("No matches", theme)
        } else {
            recent_hint("Recently opened projects will show up here", theme)
        }
    } else {
        let mut rows = column![].spacing(0);
        for project in recent {
            rows = rows.push(
                // Zed render_match：列表项显示 file_name（项目名）+ 搜索命中高亮；
                // 完整路径只在 tooltip meta。ListItem.inset(true) + Sparse =
                // 左右 6px、上下 4px，所以 padding([4,6]) + height 28。
                //
                // 不画 Zed 的项目位置图标（Screen/Server/Linux/Box）：Zed 的
                // `icon_for_remote_connection` 依赖 SerializedWorkspaceLocation
                // （Local/Ssh/Wsl/Docker），而 aacode 的一个连接对应一台 server，
                // Project 结构没有 location 字段，所有项目都在那台 server 的文件
                // 系统上；本地/远程只体现在「怎么连到 server」（ConnectionTarget），
                // 不是 per-project 属性。因此这里没有图标可显示，是刻意的省略。
                //
                // 不调 anchor_to_element()——默认 CursorTooltip 才是照搬 Zed gpui
                // tooltip 的实现（跟随光标、cursor+(1,1)）；anchor_to_element()
                // 是 iced 内置 tooltip 锚在元素上方的另一套。
                // Zed ListItem.inset(true).Sparse：.px(6).py(4) 是**内容内缩**，
                // hover 背景填充整个 border box（含 padding），因此不产生留白。
                // 这里按钮自身的 padding 只负责文字内缩；列表四周的留白由
                // 外层 container 的 padding 提供（见下方 recent 容器）。
                aa_ui_iced::Tooltip::new(
                    ButtonLike::new(highlighted_project_name(
                        &project_name(project),
                        &query,
                        colors,
                    ))
                    .on_press(AppMessage::Overlays(Message::OpenRecentProject(
                        project.path.clone(),
                    )))
                    .width(Length::Fill)
                    .padding([aa_ui_iced::px(1.0), aa_ui_iced::px(1.5)]) // py_1 / px_1p5
                    .height(Length::Fixed(aa_ui_iced::px(7.0)))
                    .into_element(theme),
                    "Open Project in This Window",
                )
                .meta(compact_path(&project.path))
                .into_element(theme),
            );
        }
        // Zed `render_results`：`max_h(results_max_height)` —— 内容少时按内容高度，
        // 多时最多 280px 并滚动。iced 0.15 用 Length::Bounded{Max, Fit} 表达上限。
        // Zed picker.rs:1542 `list().py_1()`：列表元素上下各 4px，左右无 padding。
        // iced 无 margin API，用父容器 padding 等效；scrollable 的 bounds 在
        // padding 内，与上下分隔线产生间距。左右不加（ListItem 的 px(6) 是
        // 内容内缩、hover 背景覆盖，不是留白）。
        container(scrollable(rows).height(aa_ui_iced::max_h(aa_ui_iced::px(70.0))))
            .width(Length::Fill)
            .padding(aa_ui_iced::px(1.0)) // 四边各 4px
            .boxed()
    };

    // 3. 底部分隔线 + 按钮（Zed `sidebar_recent_projects.rs:393`）：
    //    border_t_1 / border_variant；footer `p_1p5`(6px) + `gap_1`(4px)；
    //    按钮是 ButtonLike 默认样式——透明底、文字左对齐、宽度撑满、
    //    悬停才显 ghost_element_hover。
    let rule = aa_ui_iced::Divider::horizontal()
        .color(colors.border_variant)
        .into_element::<AppMessage>(theme);
    // Zed sidebar_recent_projects.rs:401：ButtonLike 内是 `h_flex().w_full()`，
    // 只有一个 Label。源码里虽有 `KeyBinding::for_action`，但 aacode 的这些
    // action 没有 keymap 绑定（Zed 默认 keymap 下也不显示），所以不画占位快捷键，
    // 避免显示 ⌘O/⌘⇧O 这类按下去没有任何效果的假提示。
    let footer_button = |label: &'static str, message: AppMessage| {
        let content = iced::widget::row![text(label).size(14.0)]
            .width(Length::Fill)
            .align_y(Alignment::Center);
        // Zed footer 的 6px 内缩在容器级 `p_1p5()` 上，按钮自身无 padding；
        // 这里也不设 padding，由外层 buttons 列统一给四边 6px。
        ButtonLike::new(content.boxed())
            .on_press(message)
            .width(Length::Fill)
            .into_element(theme)
    };
    let buttons = column![
        footer_button(
            "New Thread",
            AppMessage::Overlays(Message::NewThreadFromAddProject)
        ),
        footer_button(
            "Open Local Folders",
            AppMessage::Projects(crate::projects::Message::OpenLocalFolder)
        ),
        footer_button(
            "Open Remote Folder",
            AppMessage::Overlays(Message::OpenConnectMenu)
        ),
        footer_button(
            "Import Threads",
            AppMessage::Overlays(Message::ImportThreads)
        ),
    ]
    // Zed footer `gap_1` = 4px（sidebar_recent_projects.rs:395）。
    .spacing(aa_ui_iced::px(1.0))
    // Zed 的分割线是 footer 容器自己的 border_t_1，容器再 `p_1p5`（上下左右
    // 各 6px）。aacode 把分割线做成了独立元素，所以在 buttons 列上按容器级
    // 语义给四边各 6px（不再由每个按钮自己补左右，避免叠加成 12px）。
    .padding(aa_ui_iced::px(1.5)); // Zed footer `p_1p5`：四边各 6px

    column![search_box, divider, recent, rule, buttons]
        .spacing(0)
        .boxed()
}

/// 项目显示名（Zed `highlights_for_path` 的 file_name）：路径最后一段。
fn project_name(project: &aacode_contracts::Project) -> String {
    std::path::Path::new(&project.path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| project.title.clone())
}

/// 路径压缩显示（Zed `Path::compact()`）：home 前缀换成 `~`，如 `~/repos/foo`。
/// 只用于展示（tooltip），不影响真实路径。
fn compact_path(path: &str) -> String {
    if let Ok(home) = std::env::var("HOME") {
        if let Some(rest) = path.strip_prefix(&home) {
            return format!("~{rest}");
        }
    }
    path.to_owned()
}

/// 单行项目名 + 搜索命中高亮 —— 对应 Zed `highlights_for_path` 的第一个返回值
///（`recent_projects.rs:1950-1972`）：列表项只显示 file_name，完整路径只在 tooltip。
/// 高亮样式对应 Zed `HighlightedLabel`：只把命中字符改 `text_accent` 前景色，
/// 无背景/加粗，单行截断。
///
/// `match_indices` 给出 UTF-8 字节下标；按小写后的名称匹配，再用同样字节区间
/// 切原名称（项目名为 ASCII 时字节长度不变）。
fn highlighted_project_name<'a>(
    name: &str,
    query: &str,
    colors: &aa_theme_iced::Colors,
) -> Element<'a, AppMessage> {
    let query = query.trim();
    if query.is_empty() {
        return text(name.to_owned()).size(14.0).boxed();
    }
    let lower_name = name.to_lowercase();
    let lower_query = query.to_lowercase();
    let mut spans: Vec<iced::widget::text::Span<'a>> = Vec::new();
    let mut cursor = 0usize;
    for (start, _) in lower_name.match_indices(&lower_query) {
        if start > cursor {
            spans.push(iced::widget::text::Span::new(name[cursor..start].to_owned()));
        }
        spans.push(
            iced::widget::text::Span::new(name[start..start + lower_query.len()].to_owned())
                .color(colors.text_accent),
        );
        cursor = start + lower_query.len();
    }
    if cursor < name.len() {
        spans.push(iced::widget::text::Span::new(name[cursor..].to_owned()));
    }
    iced::widget::text::Rich::with_spans(spans)
        .size(14.0)
        .boxed()
}

/// picker 的提示行（空列表 / 未连接）：样式与 Zed 的空列表一致
///（左右各 8px，`Label::color(Muted)`）。
fn recent_hint<'a>(message: &'a str, theme: &'a AppTheme) -> Element<'a, AppMessage> {
    // Zed render_results 空态元素树（两层）：
    //   v_flex().flex_grow_1().py_2()           ← 上下 8px 留白
    //   └─ ListItem.inset(true).Sparse.disabled ← px(6).py(4) 内容内缩
    //      └─ Label::new(text).color(Muted)     ← 14px
    // 所以上层 padding 只给上下 8px；内缩（上下4/左右6）由内层提供。
    container(
        container(text(message).size(14.0).color(theme.colors().text_muted))
            .padding(iced::Padding {
                top: aa_ui_iced::px(1.0),
                right: aa_ui_iced::px(1.5),
                bottom: aa_ui_iced::px(1.0),
                left: aa_ui_iced::px(1.5),
            })
            .width(Length::Fill),
    )
    .padding(aa_ui_iced::px(2.0)) // 外层四边各 8px
    .width(Length::Fill)
    .boxed()
}

/// Import Threads 浮层内容：左栏竖直 tabs（每行一个 provider）+ 右栏该 provider 的会话。
fn import_menu_content<'a>(app: &'a App, menu: &'a ImportMenu) -> Element<'a, AppMessage> {
    let theme = &app.theme_palette;
    let colors = theme.colors();

    // —— 左栏：竖直 tabs。一行一个 provider，选中项用 ghost 背景，与设置页 Providers 同款。
    let mut tabs = column![].spacing(0);
    for agent in app.projection.server_config().agents() {
        let selected = agent.name == menu.selected;
        tabs = tabs.push(
            button(
                container(
                    column![
                        text(agent.label.clone().unwrap_or_else(|| agent.name.clone())).size(13.),
                        // 状态只在非 Ready 时提示：列表里的噪声要压到最低。
                        text(match agent.status {
                            acp_types::AgentStatus::Ready => "",
                            acp_types::AgentStatus::NotFound => "Not found",
                            acp_types::AgentStatus::MissingRunner => "Missing runner",
                            acp_types::AgentStatus::Unprepared => "Not prepared",
                        })
                        .size(11.)
                        .color(colors.text_muted),
                    ]
                    .spacing(1),
                )
                .width(Length::Fill)
                .align_x(iced::alignment::Horizontal::Left),
            )
            .on_press(AppMessage::Overlays(Message::ImportSelectAgent(
                agent.name.clone(),
            )))
            .width(Length::Fill)
            .padding([6, 8])
            .style(move |_theme, status| button::Style {
                background: if selected
                    || matches!(status, button::Status::Hovered | button::Status::Pressed)
                {
                    Some(iced::Background::Color(colors.ghost_element_hover))
                } else {
                    None
                },
                text_color: if selected { colors.text } else { colors.text_muted },
                border: iced::Border::default(),
                shadow: iced::Shadow::default(),
                snap: false,
            })
            .boxed(),
        );
    }
    let agents_empty = app.projection.server_config().agents().is_empty();
    if agents_empty {
        tabs = tabs.push(
            container(text("No providers").size(12.).color(colors.text_muted))
                .padding([6, 8])
                .boxed(),
        );
    }
    let left = container(iced::widget::scrollable(tabs).height(260.))
        .width(Length::Fixed(150.0))
        .height(Length::Fixed(260.0));

    // —— 右栏：当前 provider 的会话。
    let loading = menu.pending.iter().any(|agent| agent == &menu.selected);
    let sessions: Vec<&acp_types::DiscoveredAgentSession> = menu
        .sessions
        .iter()
        .filter(|session| session.agent == menu.selected)
        .collect();
    let mut rows = column![].spacing(0);
    if loading {
        rows = rows.push(
            container(text("Loading sessions…").size(12.).color(colors.text_muted))
                .padding([8, 10])
                .boxed(),
        );
    } else if sessions.is_empty() {
        rows = rows.push(
            container(
                text("This provider reports no sessions to import.")
                    .size(12.)
                    .color(colors.text_muted),
            )
            .padding([8, 10])
            .boxed(),
        );
    } else {
        for session in &sessions {
            rows = rows.push(
                container(
                    column![
                        text(
                            session
                                .session
                                .title
                                .clone()
                                .unwrap_or_else(|| session.session.id.clone())
                        )
                        .size(13.),
                        text(session.session.cwd.clone())
                            .size(11.)
                            .color(colors.text_muted),
                    ]
                    .spacing(1),
                )
                .width(Length::Fill)
                .padding([6, 10])
                .boxed(),
            );
        }
    }
    let list = iced::widget::scrollable(rows).height(216.);

    // 底栏：导入当前 provider 的全部会话（`session_ids` 为空 = 全部）。
    let can_import = !loading && !sessions.is_empty();
    let mut confirm = button(text(if sessions.is_empty() {
        "Import".to_owned()
    } else {
        format!("Import {} sessions", sessions.len())
    })
    .size(13.))
    .width(Length::Fill)
    .padding([5, 8])
    .style(move |_theme, status| button::Style {
        background: match status {
            button::Status::Hovered | button::Status::Pressed => {
                Some(iced::Background::Color(colors.ghost_element_hover))
            }
            _ => None,
        },
        text_color: if can_import {
            colors.text
        } else {
            colors.text_muted
        },
        border: iced::Border::default(),
        shadow: iced::Shadow::default(),
        snap: false,
    });
    if can_import {
        confirm = confirm.on_press(AppMessage::Overlays(Message::ImportConfirm));
    }
    let right = column![
        container(text(format!("Import threads from {}", menu.selected)).size(13.))
            .padding([6, 10]),
        aa_ui_iced::Divider::horizontal()
            .color(colors.border_variant)
            .into_element::<AppMessage>(theme),
        list,
        aa_ui_iced::Divider::horizontal()
            .color(colors.border_variant)
            .into_element::<AppMessage>(theme),
        container(confirm).padding([2, 2]),
    ]
    .width(Length::Fill);

    row![
        left,
        aa_ui_iced::Divider::vertical()
            .color(colors.border_variant)
            .into_element::<AppMessage>(theme),
        right
    ]
    .spacing(0)
    .boxed()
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
    .boxed()
}

/// "New Thread In…" 菜单的覆盖层：主菜单 +（展开时）worktree 子菜单。
///
/// 和 [`PopoverMenu`] 一样，底下垫一层整屏「点空白关闭」。区别是主菜单与子菜单
/// 共用这一层：子菜单若自己再盖一层，点主菜单条目会被那层吞掉。
fn new_thread_menu_overlay<'a>(
    theme: &'a AppTheme,
    viewport: iced::Size,
    menu: &'a NewThreadMenu,
    project: Option<&'a aacode_contracts::Project>,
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
            new_thread_menu_content(theme, project, is_active, &menu.repository),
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
        if let Some(repository) = menu.repository.as_ref() {
            stack = stack.push(positioned_new_thread_menu(
                new_thread_menu_surface(theme, new_thread_worktree_content(theme, repository)),
                Alignment::Start,
                iced::Padding {
                    top: sy,
                    left: sx,
                    right: margin,
                    bottom: margin,
                },
            ));
        }
    }

    stack.boxed()
}

/// 菜单主体 —— Zed `sidebar.rs:2825` 的 `ContextMenu::build`：
/// `header("New Thread In…")` + workspace 行（带 Check）+ 分隔线 + worktree 子菜单触发器。
fn new_thread_menu_content<'a>(
    theme: &'a AppTheme,
    project: Option<&'a aacode_contracts::Project>,
    is_active: bool,
    repository: &'a Option<aacode_contracts::RepositorySummary>,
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

    // workspace 行：Zed 用 Check 标出当前激活的 workspace；行内标签见
    // [`new_thread_workspace_label`]（git 项目显示 worktree 名，非 git 显示文件夹名）。
    // iced 侧只内嵌了窗口控制那几枚 SVG（见 `aa_icons::IconName::svg_bytes`），
    // 所以勾选态和 `aa_ui_iced::ContextMenu` 一样用文本 ✓。
    let check: Option<Element<'_, AppMessage>> =
        is_active.then(|| text("✓").size(13.0).color(colors.text_accent).boxed());
    let workspace = new_thread_menu_custom_entry(
        theme,
        new_thread_workspace_label(theme, project),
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
    let chevron: Element<'_, AppMessage> = text("›").size(14.0).color(colors.text_muted).boxed();
    let worktree = new_thread_menu_entry(
        theme,
        "Create New Worktree…",
        Some(chevron),
        AppMessage::Overlays(Message::NewThreadMenuWorktreeHover),
    );
    let worktree: Element<'_, AppMessage> = iced::widget::mouse_area(worktree)
        .on_enter(AppMessage::Overlays(Message::NewThreadMenuWorktreeHover))
        .boxed();

    // Zed：这个 project group 没有 git 仓库时，分隔线和 worktree 子菜单整段不画
    // （`project.is_via_collab() || project.repositories(cx).is_empty()`）。
    let mut items = column![header, workspace].spacing(0);
    if repository.is_some() {
        items = items.push(separator.boxed()).push(worktree.boxed());
    }
    items.boxed()
}

/// workspace 行的标签 —— Zed `workspace_menu_worktree_labels`：
///
/// - 非 git 项目：只有文件夹名，没有图标；
/// - git 主检出：worktree 图标 + `main`；
/// - linked worktree：worktree 图标 + 目录名（我们建 worktree 时目录名 = 名字）；
/// - 项目根在仓库子目录里：显示 `文件夹/worktree`。
fn new_thread_workspace_label<'a>(
    theme: &'a AppTheme,
    project: Option<&'a aacode_contracts::Project>,
) -> Element<'a, AppMessage> {
    let colors = theme.colors();
    let Some(project) = project else {
        return text("").boxed();
    };
    let label = workspace_menu_label(project);
    let mut content = row![].align_y(Alignment::Center).spacing(2.0);
    if label.is_git {
        // aa_icons 的 iced 侧只有窗口控制图标；worktree 图标用文本近似。
        content = content.push(text("⎇").size(11.0).color(colors.text_muted));
    }
    content = content.push(text(label.primary).size(14.0).color(colors.text));
    if let Some(secondary) = label.secondary {
        // Zed 里 `/` 与 worktree 名是 alpha 0.5 的次要色。
        content = content
            .push(text("/").size(14.0).color(colors.text_muted))
            .push(text(secondary).size(14.0).color(colors.text_muted));
    }
    content.boxed()
}

/// 菜单行标签的数据部分（不依赖 iced，方便单测）。
struct WorkspaceMenuLabel {
    /// 有 worktree 图标（git 项目）。
    is_git: bool,
    primary: String,
    secondary: Option<String>,
}

fn workspace_menu_label(project: &aacode_contracts::Project) -> WorkspaceMenuLabel {
    let folder = folder_name(&project.path).unwrap_or_else(|| project.title.clone());
    let Some(repository) = &project.repository else {
        return WorkspaceMenuLabel {
            is_git: false,
            primary: folder,
            secondary: None,
        };
    };
    let worktree_name = if repository.is_linked_worktree {
        folder_name(&repository.root).unwrap_or_else(|| folder.clone())
    } else {
        "main".to_owned()
    };
    if trim_end_slash(&project.path) != trim_end_slash(&repository.root) {
        // 项目根是仓库子目录：`子目录/worktree`。
        WorkspaceMenuLabel {
            is_git: true,
            primary: folder,
            secondary: Some(worktree_name),
        }
    } else {
        WorkspaceMenuLabel {
            is_git: true,
            primary: worktree_name,
            secondary: None,
        }
    }
}

fn folder_name(path: &str) -> Option<String> {
    std::path::Path::new(trim_end_slash(path))
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
}

fn trim_end_slash(path: &str) -> &str {
    path.trim_end_matches(['/', '\\'])
}

/// `Create New Worktree…` 子菜单：Zed `worktree_create_targets` —— 默认分支，
/// 以及当前分支（不同才出现）。
fn new_thread_worktree_content<'a>(
    theme: &'a AppTheme,
    repository: &'a aacode_contracts::RepositorySummary,
) -> Element<'a, AppMessage> {
    let mut items = column![].spacing(0);
    for branch in worktree_base_branches(repository) {
        items = items.push(new_thread_menu_entry(
            theme,
            &format!("Based on {branch}"),
            None,
            AppMessage::Overlays(Message::NewThreadMenuWorktreeTarget(branch.clone())),
        ));
    }
    items.boxed()
}

/// 可作 base 的分支：默认分支在前，当前分支不同则追加；detached HEAD 不列。
fn worktree_base_branches(repository: &aacode_contracts::RepositorySummary) -> Vec<String> {
    let mut branches = vec![repository.default_branch.clone()];
    if repository.current_branch != "HEAD" && !branches.contains(&repository.current_branch) {
        branches.push(repository.current_branch.clone());
    }
    branches.retain(|branch| !branch.is_empty());
    branches
}

/// 命名弹层内容：标题 / 依据分支 / 名字输入 / 目标目录 / 取消 + 创建。
fn worktree_dialog_content<'a>(
    theme: &'a AppTheme,
    dialog: &'a WorktreeDialog,
) -> Element<'a, AppMessage> {
    let colors = theme.colors();
    let muted = |text_value: String| text(text_value).size(12.0).color(colors.text_muted);
    let repo_name = std::path::Path::new(&dialog.repository.root)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let target = format!("../worktrees/{repo_name}/{}", dialog.name.trim());

    // 空名字时按钮置灰（`on_press` 只在名字非空时挂）。
    let create_button = if dialog.name.trim().is_empty() {
        button("创建")
    } else {
        button("创建").on_press(AppMessage::Overlays(Message::WorktreeNameSubmit))
    };

    column![
        text("Create New Worktree").size(14).color(colors.text),
        muted(format!("Based on {}", dialog.base_branch)),
        text_input("worktree name", &dialog.name)
            .id(worktree_name_input_id())
            .on_input(|value| AppMessage::Overlays(Message::WorktreeNameChanged(value)))
            .on_submit(AppMessage::Overlays(Message::WorktreeNameSubmit))
            .padding(8),
        muted(target),
        row![
            button("取消").on_press(AppMessage::Overlays(Message::DismissWorktreeDialog)),
            create_button,
        ]
        .spacing(8),
    ]
    .spacing(8)
    .padding(12)
    .boxed()
}

/// 命名弹层输入框的 id（打开时用来聚焦）。
fn worktree_name_input_id() -> iced::widget::Id {
    iced::widget::Id::from("worktree-name")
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
    let start: Element<'a, AppMessage> = text(label.to_owned()).size(14.0).color(colors.text).boxed();
    new_thread_menu_custom_entry(theme, start, end, on_press)
}

/// 同上，但左侧是一个自定义元素（workspace 行要画 worktree 图标与次要名）。
fn new_thread_menu_custom_entry<'a>(
    theme: &'a AppTheme,
    start: Element<'a, AppMessage>,
    end: Option<Element<'a, AppMessage>>,
    on_press: AppMessage,
) -> Element<'a, AppMessage> {
    let colors = theme.colors();
    let mut content = row![start, iced::widget::Space::new().width(Length::Fill)]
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
    .boxed()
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
        .boxed()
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
        .boxed()
}

/// 测试用：一个项目（仓库摘要正常由 server 下发，这里直接构造）。
#[cfg(test)]
pub(crate) fn test_project(
    id: &str,
    title: &str,
    repository: Option<&str>,
) -> aacode_contracts::Project {
    let root = format!("/tmp/aacode-{id}");
    aacode_contracts::Project {
        id: id.to_owned(),
        path: root.clone(),
        title: title.to_owned(),
        created_at: "0".into(),
        repository: repository.map(|branch| aacode_contracts::RepositorySummary {
            root: root.clone(),
            default_branch: branch.to_owned(),
            current_branch: branch.to_owned(),
            is_linked_worktree: false,
        }),
        opened: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 元素树对齐：Zed Picker 的 elevation_3 容器无 padding，分隔线贴边全宽。
    /// Add Project 菜单显式 `.padding(Padding::ZERO)`，故搜索框/分隔线从 x=0
    /// 起、宽 288px（popover min_width），而不是被旧版 4px padding 缩进。
    #[test]
    fn add_project_new_thread_opens_new_thread_menu() {
        let (mut app, _) = App::boot();
        app.projects.list.push(crate::overlays::test_project(
            "p1",
            "tmp-project",
            Some("main"),
        ));
        app.chrome.last_cursor = Some(iced::Point::new(100.0, 60.0));
        let _ = app.update(AppMessage::Overlays(Message::NewThreadFromAddProject));
        let menu = app.overlays.new_thread_menu.as_ref().expect("应弹出 New Thread 菜单");
        assert_eq!(menu.project_id, "p1");
    }

    #[test]
    fn add_project_popover_content_is_flush_with_popover_edge() {
        let (app, _) = App::boot();
        let body = container(project_popover_content(&app))
            .padding(iced::Padding::ZERO)
            .width(Length::Fixed(288.0));
        let mut ui = iced_test::simulator(body);
        let search = ui
            .find(iced::widget::Id::new("project-search-box"))
            .expect("应找到搜索框");
        let bounds = search.bounds();
        assert_eq!(
            (bounds.x, bounds.width),
            (0.0, 288.0),
            "Add Project 菜单 padding 清零后内容应贴边全宽（对齐 Zed Picker）",
        );
    }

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
        let _ = app.update(AppMessage::Threads(
            crate::threads::Message::NewThreadInProject("p1".into()),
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

    /// `Create New Worktree…` 子菜单按仓库分支列 base（Zed `worktree_create_targets`），
    /// 点一条打开命名弹层。
    #[test]
    fn new_thread_menu_worktree_submenu_lists_base_branches() {
        let (mut app, _) = App::boot();
        app.projects
            .list
            .push(test_project("p1", "tmp-project", Some("main")));
        app.projects.current = Some("p1".into());
        app.chrome.last_cursor = Some(iced::Point::new(100.0, 60.0));
        let _ = app.update(AppMessage::Threads(
            crate::threads::Message::NewThreadInProject("p1".into()),
        ));
        assert!(
            app.overlays
                .new_thread_menu
                .as_ref()
                .unwrap()
                .repository
                .is_some(),
            "server 下发了仓库摘要，应显示 worktree 项"
        );

        {
            // git 项目：行首是 worktree 图标，主检出的 worktree 名是 `main`
            // （Zed `workspace_menu_worktree_labels`），不显示 project title。
            let mut ui = iced_test::simulator(app.view(iced::window::Id::unique()));
            assert!(ui.find("⎇").is_ok(), "git 项目应有 worktree 图标");
            assert!(ui.find("main").is_ok(), "主检出的 worktree 名是 main");
        }

        // 悬停 `Create New Worktree…`：子菜单贴在主菜单右侧、与悬停行顶部对齐。
        app.chrome.last_cursor = Some(iced::Point::new(120.0, 120.0));
        let _ = app.update(AppMessage::Overlays(Message::NewThreadMenuWorktreeHover));
        let menu = app.overlays.new_thread_menu.as_ref().expect("菜单应打开");
        let submenu = menu.worktree_menu.expect("子菜单应展开");
        assert_eq!(submenu.x, menu.anchor.x + 1.0);
        assert_eq!(submenu.y, 120.0 - NEW_THREAD_MENU_ITEM_HEIGHT / 2.0);

        {
            let mut ui = iced_test::simulator(app.view(iced::window::Id::unique()));
            assert!(ui.find("Based on main").is_ok(), "子菜单应列出默认分支");
        }

        // 点 `Based on main`：关菜单、打开命名弹层。
        let _ = app.update(AppMessage::Overlays(Message::NewThreadMenuWorktreeTarget(
            "main".into(),
        )));
        assert!(app.overlays.new_thread_menu.is_none(), "选完 base 应关菜单");
        let dialog = app
            .overlays
            .worktree_dialog
            .as_ref()
            .expect("应打开命名弹层");
        assert_eq!(dialog.base_branch, "main");

        {
            let mut ui = iced_test::simulator(app.view(iced::window::Id::unique()));
            assert!(ui.find("Create New Worktree").is_ok(), "应显示弹层标题");
            assert!(ui.find("Based on main").is_ok(), "应显示依据分支");
            assert!(ui.find("创建").is_ok(), "应有创建按钮");
        }
    }

    /// 菜单行的标签随 git 状态变化（Zed `workspace_menu_worktree_labels`）。
    #[test]
    fn workspace_row_label_follows_repository_state() {
        use aacode_contracts::{Project, RepositorySummary};

        let project = |path: &str, repository: Option<RepositorySummary>| Project {
            id: "p1".into(),
            path: path.into(),
            title: "标题".into(),
            created_at: "0".into(),
            repository,
            opened: true,
        };
        let repo = |root: &str, linked: bool| {
            Some(RepositorySummary {
                root: root.into(),
                default_branch: "main".into(),
                current_branch: "main".into(),
                is_linked_worktree: linked,
            })
        };

        // 非 git：无图标、文件夹名。
        let label = workspace_menu_label(&project("/tmp/demo", None));
        assert!(!label.is_git);
        assert_eq!(label.primary, "demo");
        assert_eq!(label.secondary, None);

        // git 主检出：图标 + `main`。
        let label = workspace_menu_label(&project("/tmp/demo", repo("/tmp/demo", false)));
        assert!(label.is_git);
        assert_eq!(label.primary, "main");
        assert_eq!(label.secondary, None);

        // linked worktree：图标 + 目录名。
        let label = workspace_menu_label(&project(
            "/tmp/worktrees/demo/nimble-sky",
            repo("/tmp/worktrees/demo/nimble-sky", true),
        ));
        assert!(label.is_git);
        assert_eq!(label.primary, "nimble-sky");
        assert_eq!(label.secondary, None);

        // 项目根在仓库子目录：`子目录/worktree`。
        let label = workspace_menu_label(&project("/tmp/demo/crates/app", repo("/tmp/demo", false)));
        assert!(label.is_git);
        assert_eq!(label.primary, "app");
        assert_eq!(label.secondary.as_deref(), Some("main"));
    }

    /// 命名弹层：空名字不提交；没连 server 时提示并保留弹层。
    #[test]
    fn worktree_dialog_validates_name_and_requires_server() {
        let (mut app, _) = App::boot();
        app.projects
            .list
            .push(test_project("p1", "tmp-project", Some("main")));
        app.projects.current = Some("p1".into());
        app.chrome.last_cursor = Some(iced::Point::new(100.0, 60.0));
        let _ = app.update(AppMessage::Threads(
            crate::threads::Message::NewThreadInProject("p1".into()),
        ));
        let _ = app.update(AppMessage::Overlays(Message::NewThreadMenuWorktreeHover));
        let _ = app.update(AppMessage::Overlays(Message::NewThreadMenuWorktreeTarget(
            "main".into(),
        )));

        // 空名字：报错但弹层留着，方便接着输入。
        let _ = app.update(AppMessage::Overlays(Message::WorktreeNameSubmit));
        assert!(app.overlays.worktree_dialog.is_some());
        assert!(!app.notifications.items.is_empty(), "空名字应给提示");

        // 有名字但没有 server：同样留在弹层里报错（路径只能在 server 侧解释）。
        let _ = app.update(AppMessage::Overlays(Message::WorktreeNameChanged(
            "nimble-sky".into(),
        )));
        {
            // 目标目录提示跟着输入变化（`<仓库父目录>/worktrees/<仓库名>/<name>`）。
            let mut ui = iced_test::simulator(app.view(iced::window::Id::unique()));
            assert!(
                ui.find("../worktrees/aacode-p1/nimble-sky").is_ok(),
                "弹层应提示 worktree 的目标目录"
            );
        }
        let _ = app.update(AppMessage::Overlays(Message::WorktreeNameSubmit));
        assert!(app.overlays.worktree_dialog.is_some());

        let _ = app.update(AppMessage::Overlays(Message::DismissWorktreeDialog));
        assert!(app.overlays.worktree_dialog.is_none());
    }

    /// 非 git 项目：Zed 在 `repositories(cx).is_empty()` 时不画分隔线和 worktree 子菜单。
    #[test]
    fn new_thread_menu_hides_worktree_entry_without_repository() {
        let (mut app, _) = App::boot();
        app.projects
            .list
            .push(test_project("p1", "plain-project", None));
        app.chrome.last_cursor = Some(iced::Point::new(100.0, 60.0));
        let _ = app.update(AppMessage::Threads(
            crate::threads::Message::NewThreadInProject("p1".into()),
        ));

        {
            let menu = app.overlays.new_thread_menu.as_ref().expect("菜单应打开");
            assert!(menu.repository.is_none(), "没有仓库摘要就是非 git 项目");
            let mut ui = iced_test::simulator(app.view(iced::window::Id::unique()));
            assert!(ui.find("New Thread In…").is_ok(), "菜单 header 仍应保留");
            // 非 git 项目：没有 worktree 图标，行内是文件夹名。
            assert!(ui.find("aacode-p1").is_ok(), "菜单行应显示文件夹名");
            assert!(ui.find("⎇").is_err(), "非 git 项目不应有 worktree 图标");
            assert!(
                ui.find("Create New Worktree…").is_err(),
                "非 git 项目不应有 worktree 子菜单"
            );
        }

        // 即便收到 hover 消息也不会展开子菜单。
        let _ = app.update(AppMessage::Overlays(Message::NewThreadMenuWorktreeHover));
        assert!(
            app.overlays
                .new_thread_menu
                .as_ref()
                .unwrap()
                .worktree_menu
                .is_none()
        );
    }
}
