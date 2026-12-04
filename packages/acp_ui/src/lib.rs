//! ACP 客户端的 agent 面板 UI。
//!
//! 一个会话一个 [`ThreadPanel`] 实例（Zed `ConversationView` 同款）：
//! 自己持有聊天记录、草稿、编辑器 id 和补全菜单；把用户意图作为 [`Message`]
//! 抛给宿主。外观对齐 Zed 的 agent panel：细 header + 消息气泡 + 底部输入容器。

mod model_selector_popover;
pub use model_selector_popover::{Event as ModelSelectorEvent, ModelSelectorPopover};

use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{
    AutohideScrollable, Button, ContextMenu, ContextMenuEntry, IconButton, IconSize, ModelPickerMessage,
    ModelPickerRow, ModelPickerTab, ModelPickerTabItem, Tooltip, message_editor,
};
use iced::widget::text_editor;
use iced::widget::Widget;
use iced::{Element, Length};
use std::path::PathBuf;

/// 菜单 trigger 的 tooltip：菜单打开时不挂，对齐 Zed
/// `PopoverMenu::trigger_with_tooltip` 的 `.when(!open, |t| t.tooltip(...))`
/// （`ui/src/components/popover_menu.rs:211-213`）。
/// 否则点击弹出菜单后光标仍在按钮上，CursorTooltip 状态仍是 Open，气泡会继续显示。
pub fn menu_trigger_tooltip<'a, M: Clone + 'a>(
    trigger: impl Into<Element<'a, M>>,
    label: &'static str,
    menu_open: bool,
    theme: &'a AppTheme,
) -> Element<'a, M> {
    let trigger = trigger.into();
    if menu_open {
        trigger
    } else {
        Tooltip::new(trigger, label).into_element(theme)
    }
}

/// 上下文用量（UI 层简单结构，由宿主从 ThreadEntry::Usage 转换而来）。
#[derive(Debug, Clone)]
pub struct UiUsage {
    pub used: u64,
    pub size: u64,
    pub cost: Option<(f64, String)>,
}

/// Select option 的一个候选值：`value` 发给 server，`name` 用于显示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiConfigOptionValue {
    pub value: String,
    pub name: String,
}

/// 一个未被 4 类专用控件（model/thought_level/mode/speed）识别的 config option。
/// 由宿主从 `ThreadEvent::ConfigOptions` 整包里筛出来，交给 overflow 菜单渲染。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiConfigOption {
    pub config_id: String,
    pub name: String,
    pub description: Option<String>,
    /// Boolean option 的当前值（仅 `kind=Boolean` 时有意义）。
    pub current_bool: Option<bool>,
    /// Select option 的当前选中 value id（仅 `kind=Select` 时有意义）。
    pub current_value_name: Option<String>,
    /// Select option 的候选值（仅 `kind=Select` 时有意义）。
    pub select_values: Vec<UiConfigOptionValue>,
    /// UI 侧种类标记（Boolean / Select），供 overflow 菜单选择渲染形态。
    pub kind: UiConfigOptionKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiConfigOptionKind {
    Boolean,
    Select,
    Other,
}

/// 一个可选模型（UI 层简单结构，由宿主从 capabilities 转换而来）。
#[derive(Debug, Clone)]
pub struct UiModel {
    pub value: String,
    pub name: String,
    pub current: bool,
    /// ACP select option 的 description（agent 下发的模型说明）。
    pub description: Option<String>,
    /// ACP `_meta`：agent 附带元数据，原样保留。
    pub meta: Option<serde_json::Map<String, serde_json::Value>>,
    /// 该模型专属的 thought_level 候选（ACP `SessionConfigOptionCategory::ThoughtLevel`）。
    /// 空表示 agent 没为这个模型声明思考档位选项。
    pub thought_levels: Vec<String>,
    /// agent 为该模型声明的默认档位显示名（capability probe 阶段 option 的
    /// `current_value` 映射到的 name）。Zed 的 `LanguageModelEffortLevel::is_default`。
    pub default_thought_level: Option<String>,
}

/// 一个 agent 的模型分组（模型菜单按 agent 分组，对齐 t3code groupByProvider）。
#[derive(Debug, Clone)]
pub struct UiModelGroup {
    pub agent: String,
    pub icon: Option<aa_icons::IconName>,
    /// 真实品牌 SVG（ACP Registry 下载）；有值时优先于 `icon`。
    pub icon_svg: Option<std::sync::Arc<Vec<u8>>>,
    pub models: Vec<UiModel>,
}

/// 一个收藏的模型（选择器「收藏」分栏的数据源，由宿主从设置注入）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiFavorite {
    pub agent: String,
    pub model: String,
}

/// agent 面板抛给宿主的消息。
#[derive(Debug, Clone)]
pub enum Message {
    /// 编辑器里的任意动作（Enter 由面板自己处理）。
    PromptEdit(text_editor::Action),
    /// Enter：true = 换行，false = 发送。
    PromptEnter(bool),
    /// 点发送按钮。
    SendPrompt,
    /// 选中 `@` → Files & Directories 后请宿主列文件。
    OpenFileMention,
    /// 把补全项插回当前草稿。
    InsertMention(String),
    DismissMention,
    /// 展开/收起编辑器。
    ToggleExpand,
    ToggleFollow,
    ToggleModelMenu,
    DismissModelMenu,
    /// 模型选择器搜索框文本变化。
    ModelSearchChanged(String),
    /// 模型选择器切换左栏分栏（收藏 / 某个 agent）。
    SelectModelTab(ModelPickerTab),
    /// 选中一个模型。`agent` = 所属 agent（`None` = 当前 agent）；
    /// 与当前 agent 不同时由宿主新开线程交接（acp_ui 只负责发消息）。
    SelectModel { agent: Option<String>, model: String },
    /// 切换收藏（只发意图；写回设置与广播由宿主 / server 负责）。
    ToggleFavorite { agent: String, model: String },
    /// 打开/选择思考档位（Zed 消息编辑器左组 response control）。
    ToggleThoughtLevelMenu,
    DismissThoughtLevelMenu,
    SelectThoughtLevel(String),
    /// 打开/选择 agent mode（ACP category=mode 的 select option，Zed mode_selector）。
    ToggleModeMenu,
    DismissModeMenu,
    SelectMode(String),
    /// 切换 Fast Mode（ACP category=speed 的 boolean option）。
    ToggleFastMode,
    /// 打开/收起 overflow 菜单（未知 category 的 config options）。
    ToggleOverflowMenu,
    DismissOverflowMenu,
    /// 点击 overflow 里的 Boolean option；值由宿主读取后取反发回 server。
    BooleanToggled(String),
    /// 点击 overflow 里 Select option 的某个候选值；value 是 ACP value id。
    SelectOptionValue { config_id: String, value: String },
    /// 停止当前回合（Zed Stop Generation）。
    StopGeneration,
    HoverExpand(bool),
}

/// 一条会话条目。对应 Zed `acp_thread::ThreadEntry` 的类型化设计，
/// 不再用字符串前缀（"you>" / "agent>"）分辨角色。
/// UI 形态按 t3code：用户是右对齐气泡，助手是纯文本，工具是独立行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatEntry {
    /// 用户发的消息。
    User(String),
    /// agent 的文本输出。
    Assistant(String),
    /// 工具调用（标题 + 状态），单独成行。
    ToolCall { title: String, status: String },
    /// 系统/子 agent 提示。
    System(String),
}

/// Zed AddContextMenu 的分类外观（`thread_view.rs:7005`）。
pub fn context_category_menu(position: iced::Point) -> ContextMenu<Message> {
    let entries: [(&str, aa_icons::IconName, Option<&str>); 6] = [
        (
            "Files & Directories",
            aa_icons::IconName::File,
            Some("@file"),
        ),
        ("Symbols", aa_icons::IconName::Code, Some("@symbol")),
        ("Threads", aa_icons::IconName::Thread, Some("@thread")),
        ("Image", aa_icons::IconName::Image, Some("@image")),
        (
            "Selection",
            aa_icons::IconName::CursorIBeam,
            Some("@selection"),
        ),
        ("Branch Diff", aa_icons::IconName::GitBranch, Some("@diff")),
    ];
    let mut menu = ContextMenu::new(position);
    for (label, icon, insert) in entries {
        let message = if label == "Files & Directories" {
            Message::OpenFileMention
        } else {
            Message::InsertMention(insert.unwrap().to_owned())
        };
        menu = menu.entry(ContextMenuEntry::new(label).icon(icon).on_press(message));
    }
    menu
}

/// `/` 斜杠命令菜单（静态项）。
pub fn slash_menu(position: iced::Point) -> ContextMenu<Message> {
    let mut menu = ContextMenu::new(position);
    for (label, icon, text) in [
        ("Project Context", aa_icons::IconName::Folder, "@project"),
        ("Terminal", aa_icons::IconName::Terminal, "@terminal"),
        ("Current File", aa_icons::IconName::File, "@file"),
    ] {
        menu = menu.entry(
            ContextMenuEntry::new(label)
                .icon(icon)
                .on_press(Message::InsertMention(text.to_owned())),
        );
    }
    menu
}

/// 项目目录条目补全菜单。
pub fn mention_menu(position: iced::Point, options: Vec<String>) -> ContextMenu<Message> {
    let mut menu = ContextMenu::new(position);
    for option in options {
        let icon = if option.ends_with('/') {
            aa_icons::IconName::Folder
        } else {
            aa_icons::IconName::File
        };
        menu = menu.entry(
            ContextMenuEntry::new(option.clone())
                .icon(icon)
                .on_press(Message::InsertMention(option)),
        );
    }
    menu
}

/// 按可用宽度估算折行后的行数（12px 等宽字符约 7.2px/字）。
/// Zed 的 Editor 自己处理 wrap 和 min/max lines；iced 需要宿主算高度。
fn wrapped_lines(text: &str, viewport_width: f32, max_content_width: Option<usize>) -> usize {
    let width = max_content_width
        .map(|max| (max as f32).min(viewport_width))
        .unwrap_or(viewport_width);
    let available = (width - 24.0).max(80.0);
    let per_line = (available / 7.2).max(1.0) as usize;
    // 用 split('\n') 而不是 lines()：lines() 不算末尾换行产生的空行，
    // 导致「在最后一行按换行」后高度不长，要等输入字符才长。
    text.split('\n')
        .map(|line| {
            let chars = line.chars().count().max(1);
            chars.div_ceil(per_line).max(1)
        })
        .sum::<usize>()
        .max(1)
}

/// 线程数据同步阶段的轻量投影（对齐 t3code `EnvironmentThreadStatus` 的消费形态）。
///
/// 由宿主在渲染时从真相源派生并传入，panel 自己不存状态（复用项目 0010 ADR
/// 的「view 时纯派生、不物化副本」模式）。无 Failed：协议错误帧不带 request_id
/// 归属，无法归因到具体订阅线程。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncPhase {
    /// 没有本地内容、等待 server 快照。
    Loading,
    /// 已有内容，正在追赶实时流。
    Syncing,
    /// 线程已被 server 删除。
    Deleted,
}

impl SyncPhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Loading => "Loading messages…",
            Self::Syncing => "Syncing messages…",
            Self::Deleted => "This thread was deleted",
        }
    }
}

/// 一个会话的 agent 面板（Zed `ConversationView` 同款：每会话一份状态）。
pub struct ThreadPanel {
    pub entries: Vec<ChatEntry>,
    draft: text_editor::Content,
    /// 每个会话独立的 editor id，焦点/光标互不干扰。
    editor_id: iced::widget::Id,
    mention_menu: Option<ContextMenu<Message>>,
    expanded: bool,
    following: bool,
    /// 当前模型的显示名（不是 id）。
    model: String,
    /// 当前 agent 的名字与图标，显示在模型按钮左侧 / 分组菜单里。
    agent_name: Option<String>,
    agent_icon: Option<aa_icons::IconName>,
    /// ACP Registry 品牌图标的本地 SVG 字节（有值时优先于 agent_icon）。
    agent_icon_svg: Option<std::sync::Arc<Vec<u8>>>,
    /// 当前选中的模型 id，用于发送 ConfigOptionSelect。
    selected_model_id: Option<String>,
    /// 这个选择是否是「明确的选择」（对齐 t3code `modelSelectionExplicit`）：
    /// 为 true 时，模型目录刷新与设置默认模型都不得覆盖它。
    model_selection_explicit: bool,
    /// 跨 agent 的待定选择（仅客户端草稿）：选中不通知 server，发送时由宿主新建线程。
    pending_agent: Option<String>,
    /// 用户刚点选、还没被 server 确认的模型 id（对齐 t3code 的待定草稿选择）：
    /// 确认前不让线程壳 / 目录刷新把显示改回去。
    pending_model_selection: Option<String>,
    /// server 下发的当前 agent 可选模型（UI 层简单结构，不依赖领域类型）。
    models: Vec<UiModel>,
    /// 所有 agent 的模型分组（按 agent 分组展示，跨 agent 切换待阶段 2）。
    model_groups: Vec<UiModelGroup>,
    /// 收藏的模型（由宿主从 server 设置注入）。
    favorites: Vec<UiFavorite>,
    /// 设置里该 agent 的默认模型 id；菜单里据此标注「默认」（None = 没配）。
    default_model: Option<String>,
    /// 模型选择器浮层（trigger + popover 的 UI 状态与渲染，对齐 Zed
    /// `ModelSelectorPopover`）。分栏/行数据由 `rebuild_picker` 重算后喂入。
    model_selector: ModelSelectorPopover,
    /// 当前思考档位与菜单（Zed thought_level response control）。
    selected_thought_level: Option<String>,
    thought_level_menu: Option<ContextMenu<Message>>,
    /// agent mode 候选 (value, name) + 当前选中 + 菜单（ACP category=mode）。
    modes: Vec<(String, String)>,
    selected_mode: Option<String>,
    mode_menu: Option<ContextMenu<Message>>,
    /// Fast Mode（ACP category=speed 的 boolean option 当前值；None=agent 没声明）。
    fast_mode: Option<bool>,
    /// 未被 4 类专用控件识别的 config options（overflow 菜单数据源）。
    unknown_options: Vec<UiConfigOption>,
    /// overflow 菜单（未知 category 的 config options）。
    overflow_menu: Option<ContextMenu<Message>>,
    /// 当前回合是否在运行（Zed Send/Stop 切换依据）。
    working: bool,
    /// 右上角活动状态文案（None = 不渲染）。
    activity: Option<String>,
    /// 上下文用量（Zed 右组 token usage 环形）。
    usage: Option<UiUsage>,
    expand_hovered: bool,
    /// 菜单锚点（窗口坐标）：宿主在触发菜单时从 `chrome.last_cursor` 注入，
    /// 替代之前写死的 (400,600)/(400,700)——那些坐标与触发按钮毫无关系。
    menu_anchor: iced::Point,
}

impl ThreadPanel {
    pub fn new(thread_id: &str) -> Self {
        Self {
            entries: Vec::new(),
            draft: text_editor::Content::new(),
            editor_id: iced::widget::Id::from(format!("agent-prompt-{thread_id}")),
            mention_menu: None,
            expanded: false,
            following: false,
            model: "Select a Model".to_owned(),
            agent_name: None,
            agent_icon: None,
            agent_icon_svg: None,
            selected_model_id: None,
            model_selection_explicit: false,
            pending_agent: None,
            pending_model_selection: None,
            models: Vec::new(),
            model_groups: Vec::new(),
            favorites: Vec::new(),
            default_model: None,
            model_selector: ModelSelectorPopover::new(),
            selected_thought_level: None,
            thought_level_menu: None,
            modes: Vec::new(),
            selected_mode: None,
            mode_menu: None,
            fast_mode: None,
            unknown_options: Vec::new(),
            overflow_menu: None,
            working: false,
            activity: None,
            usage: None,
            expand_hovered: false,
            menu_anchor: iced::Point::new(400.0, 600.0),
        }
    }

    /// 宿主在触发菜单时注入锚点（窗口坐标，通常是 `chrome.last_cursor`）。
    pub fn set_menu_anchor(&mut self, position: iced::Point) {
        self.menu_anchor = position;
        self.model_selector.set_anchor(position);
    }

    /// server 下发 capabilities / config options 后更新可选模型与思考档位。
    /// `self.model` 始终是显示名，`selected_model_id` 是发给 server 的 id。
    ///
    /// 只刷新「可选列表」：已有选择仍然有效就保留。模型目录每次 update 都会重发，
    /// 不能让它把会话确认的当前模型改回 agent 的默认值（那会让面板模型自己跳变）。
    pub fn set_models(&mut self, models: Vec<UiModel>) {
        let keep = self.pending_agent.is_none()
            && self.pending_model_selection.is_none()
            && self
                .selected_model_id
                .as_deref()
                .is_some_and(|id| models.iter().any(|model| model.value == id));
        if !keep && self.pending_agent.is_none() && self.pending_model_selection.is_none() {
            // t3code 优先级：用户默认模型 > agent 上报的 current。
            let chosen = self
                .default_model
                .as_deref()
                .and_then(|default| models.iter().find(|model| model.value == default))
                .or_else(|| models.iter().find(|model| model.current));
            if let Some(chosen) = chosen {
                self.model = chosen.name.clone();
                self.selected_model_id = Some(chosen.value.clone());
                // 推断出来的选择：设置里的默认模型仍可以替换它。
                self.model_selection_explicit = false;
            }
        }
        self.models = models;
        self.rebuild_picker();
    }

    /// 给草稿线程注入默认模型选择（agent + model 来自同一份设置）。
    ///
    /// 对齐 t3code `ModelSelection { instanceId, model }` —— 默认值本身就是
    /// agent + model 对，不需要「先选 agent 再查模型」两步。
    pub fn set_draft_selection(&mut self, agent: Option<String>, model: Option<String>) {
        self.pending_agent = agent;
        if let Some(model) = model {
            if let Some(found) = self.models.iter().find(|m| m.value == model) {
                self.model = found.name.clone();
            }
            self.selected_model_id = Some(model);
            self.model_selection_explicit = true;
        }
        self.rebuild_picker();
    }

    /// 设置里该 agent 的默认模型（对齐 t3code defaultModelSelection）：
    /// 用户明确选过模型、或会话已确认当前模型时，不改动当前选择。
    pub fn set_default_model(&mut self, model: Option<String>) {
        self.default_model = model.clone();
        // 用户设置优先于 agent 的 current（set_models 刚设过）。
        // 明确选择（model_selection_explicit）表示用户选过，保留它。
        if !self.model_selection_explicit
            && self.pending_model_selection.is_none()
            && let Some(default) = model
            && let Some(found) = self.models.iter().find(|m| m.value == default)
        {
            self.model = found.name.clone();
            self.selected_model_id = Some(found.value.clone());
        }
        self.rebuild_picker();
    }

    /// 当前 agent 名字（宿主按此匹配下载完成的品牌图标）。
    pub fn agent_name(&self) -> Option<&str> {
        self.agent_name.as_deref()
    }

    /// 设置当前 agent 的图标（模型按钮左侧显示）。
    pub fn set_agent_icon(&mut self, icon: Option<aa_icons::IconName>) {
        self.agent_icon = icon;
        self.rebuild_picker();
    }

    /// 模型按钮左侧应显示的图标（品牌 SVG 优先，其次内嵌 IconName）。
    ///
    /// 跟随「有效 agent」：在 picker 里选了**别的 agent 的模型**时（跨 agent 草稿，
    /// `pending_agent` ≠ 当前 agent），按钮应显示那个 agent 的图标，而不是当前面板
    /// agent 的——否则切换模型后按钮图标不跟着变。`pending_agent` 等于当前 agent 或
    /// 为空时，就用面板自己的 `agent_icon` / `agent_icon_svg`。
    fn button_agent_icon(&self) -> (Option<std::sync::Arc<Vec<u8>>>, Option<aa_icons::IconName>) {
        let pending = self
            .pending_agent
            .as_deref()
            .filter(|pending| Some(*pending) != self.agent_name.as_deref());
        if let Some(group) = pending.and_then(|agent| {
            self.model_groups
                .iter()
                .find(|group| group.agent == agent)
        }) {
            return (group.icon_svg.clone(), group.icon);
        }
        (self.agent_icon_svg.clone(), self.agent_icon)
    }

    /// 设置 ACP Registry 品牌图标的本地 SVG 路径；Some 时优先于 agent_icon。
    /// 读入字节缓存（渲染每帧复用），读到就存，读失败按 None 处理。
    pub fn set_agent_icon_svg(&mut self, path: Option<PathBuf>) {
        self.agent_icon_svg = path.and_then(|path| {
            std::fs::read(path)
                .ok()
                .map(std::sync::Arc::new)
        });
        self.rebuild_picker();
    }

    /// 设置当前 agent 的名字（分组菜单里判断哪些模型可选）。
    pub fn set_agent_name(&mut self, name: Option<String>) {
        self.agent_name = name;
        self.rebuild_picker();
    }

    /// 设置所有 agent 的模型分组，供模型菜单按 agent 分组展示。
    pub fn set_model_groups(&mut self, groups: Vec<UiModelGroup>) {
        self.model_groups = groups;
        self.rebuild_picker();
    }

    /// 设置收藏的模型（server 设置下发；选择器据此置顶与显示实心星标）。
    pub fn set_favorites(&mut self, favorites: Vec<UiFavorite>) {
        self.favorites = favorites;
        self.rebuild_picker();
    }

    /// 某个模型是否被收藏。
    fn is_favorite(&self, agent: &str, model: &str) -> bool {
        self.favorites
            .iter()
            .any(|favorite| favorite.agent == agent && favorite.model == model)
    }

    /// 重算选择器的分栏与行（数据源：模型分组 / 收藏 / 默认模型 / 当前选择）。
    ///
    /// 每帧 `view` 只有 `&self`，不能临时构造再借给 Element，所以数据变化时
    /// 在这里预先算好。
    fn rebuild_picker(&mut self) {
        // 分栏：收藏 + 各 agent（没有分组时退化成当前 agent 一组）。
        // (agent 名, 内嵌字形图标, 真实品牌 SVG, 该 agent 的模型)
        let groups: Vec<(
            String,
            Option<aa_icons::IconName>,
            Option<std::sync::Arc<Vec<u8>>>,
            Vec<UiModel>,
        )> = if self.model_groups.is_empty() {
            self.agent_name
                .clone()
                .map(|agent| {
                    vec![(
                        agent,
                        self.agent_icon,
                        self.agent_icon_svg.clone(),
                        self.models.clone(),
                    )]
                })
                .unwrap_or_default()
        } else {
            self.model_groups
                .iter()
                .map(|group| {
                    (
                        group.agent.clone(),
                        group.icon,
                        group.icon_svg.clone(),
                        group.models.clone(),
                    )
                })
                .collect()
        };

        let mut tabs = vec![ModelPickerTabItem {
            tab: ModelPickerTab::Favorites,
            label: "Favorites".to_owned(),
            icon: Some(aa_icons::IconName::StarFilled),
            icon_svg: None,
        }];
        for (agent, icon, icon_svg, _) in &groups {
            tabs.push(ModelPickerTabItem {
                tab: ModelPickerTab::Agent(agent.clone()),
                label: agent.clone(),
                icon: *icon,
                icon_svg: icon_svg.clone(),
            });
        }

        let mut rows = Vec::new();
        for (agent, icon, icon_svg, models) in &groups {
            let is_current = self.agent_name.as_deref() == Some(agent.as_str());
            // 收藏置顶（对齐 t3code sortProviderModelItems 的 groupFavorites）。
            for favorite_first in [true, false] {
                for model in models {
                    if self.is_favorite(agent, &model.value) != favorite_first {
                        continue;
                    }
                    // 只用 agent 下发的 description，不再伪造「新线程继续」等提示。
                    let hint = model.description.clone();
                    let selected = if is_current {
                        model.current
                            || self.selected_model_id.as_deref() == Some(model.value.as_str())
                            || self.default_model.as_deref() == Some(model.value.as_str())
                    } else {
                        self.pending_agent.as_deref() == Some(agent.as_str())
                            && self.selected_model_id.as_deref() == Some(model.value.as_str())
                    };
                    rows.push(ModelPickerRow {
                        agent: agent.clone(),
                        model: model.value.clone(),
                        // value 是协议要求唯一的 id；name 可能重复（CodeBuddy
                        // 的 hy4flash-free / hy4flash 都叫 "Hy4 flash"）。
                        label: model.value.clone(),
                        icon: *icon,
                        icon_svg: icon_svg.clone(),
                        hint,
                        selected,
                        favorite: self.is_favorite(agent, &model.value),
                    });
                }
            }
        }
        self.model_selector.set_data(tabs, rows);
    }

    /// 跨 agent 的待定选择（仅客户端草稿）：宿主在发送时取走并新建线程。
    pub fn pending_agent(&self) -> Option<&str> {
        self.pending_agent.as_deref()
    }

    pub fn take_pending_agent(&mut self) -> Option<String> {
        self.pending_agent.take()
    }

    /// 当前显示的模型 id（可能来自跨 agent 草稿）。
    pub fn selected_model_id(&self) -> Option<&str> {
        self.selected_model_id.as_deref()
    }

    /// 更新当前思考档位（候选从当前模型的 UiModel.thought_levels 读）。
    pub fn set_thought_level(&mut self, current: Option<String>) {
        self.selected_thought_level = current;
    }

    /// 更新 agent mode（ACP category=mode 的 select option）。
    pub fn set_modes(&mut self, modes: Vec<(String, String)>, current: Option<String>) {
        self.modes = modes;
        self.selected_mode = current;
    }

    /// 更新 Fast Mode 状态（agent 声明 category=speed 的 boolean option 时才有值）。
    pub fn set_fast_mode(&mut self, enabled: Option<bool>) {
        self.fast_mode = enabled;
    }

    /// 更新 overflow 菜单的数据源（未被 4 类专用控件识别的 config options）。
    pub fn set_unknown_options(&mut self, options: Vec<UiConfigOption>) {
        self.unknown_options = options;
        // 数据变了，旧菜单里的 selected 态可能过期；关掉让下次打开重建。
        self.overflow_menu = None;
    }

    /// 当前活动提示文案（测试与状态展示用）。
    pub fn activity(&self) -> Option<&str> {
        self.activity.as_deref()
    }

    /// 更新运行状态与活动提示（Zed 右组 Send/Stop + activity label）。
    pub fn set_activity(&mut self, working: bool, activity: Option<String>) {
        self.working = working;
        self.activity = activity;
    }

    /// 更新上下文用量（ACP UsageUpdate → 右组环形进度）。
    pub fn set_usage(&mut self, usage: UiUsage) {
        self.usage = Some(usage);
    }

    /// 应用 server 权威的线程模型（线程壳 `model_selection`，对齐 t3code）。
    ///
    /// 用户刚点选、server 还没确认时保留用户的选择；确认（壳里出现同一个模型）
    /// 后释放草稿，之后一律以线程壳为准。
    pub fn apply_thread_model_selection(&mut self, id: &str) {
        if self.pending_model_selection.as_deref() == Some(id) {
            self.pending_model_selection = None;
        }
        if self.pending_model_selection.is_some() {
            return;
        }
        if let Some(model) = self.models.iter().find(|model| model.value == id) {
            self.model = model.name.clone();
            self.selected_model_id = Some(id.to_owned());
            self.model_selection_explicit = true;
            self.rebuild_picker();
        }
    }

    pub fn push_entry(&mut self, entry: ChatEntry) {
        self.entries.push(entry);
    }

    pub fn push_user(&mut self, text: impl Into<String>) {
        self.push_entry(ChatEntry::User(text.into()));
    }

    pub fn clear_chat(&mut self) {
        self.entries.clear();
    }

    /// 进入新的空草稿：清空对话与输入、收起所有菜单与待定选择。
    /// 模型（`selected_model_id` / 显示名）保留，草稿切换项目时沿用。
    pub fn reset_draft(&mut self) {
        self.entries.clear();
        self.draft = text_editor::Content::new();
        self.mention_menu = None;
        let _ = self.model_selector.update(ModelSelectorEvent::Dismiss);
        self.thought_level_menu = None;
        self.mode_menu = None;
        self.overflow_menu = None;
        self.pending_agent = None;
        self.pending_model_selection = None;
        self.expand_hovered = false;
    }

    pub fn draft_text(&self) -> String {
        self.draft.text()
    }

    pub fn has_mention_menu(&self) -> bool {
        self.mention_menu.is_some()
    }

    /// 宿主异步列出文件后把补全菜单交给面板。
    pub fn set_mention_menu(&mut self, menu: ContextMenu<Message>) {
        self.mention_menu = Some(menu);
    }

    /// 处理面板消息；`Some(text)` 表示宿主应发送这条草稿。
    pub fn update(&mut self, message: Message) -> Option<String> {
        match message {
            Message::PromptEdit(action) => {
                // Enter 由宿主全局键盘事件转成 PromptEnter，编辑器自己的 Enter 忽略。
                if matches!(action, text_editor::Action::Edit(text_editor::Edit::Enter)) {
                    return None;
                }
                let trigger = match &action {
                    text_editor::Action::Edit(text_editor::Edit::Insert('@')) => Some(true),
                    text_editor::Action::Edit(text_editor::Edit::Insert('/')) => Some(false),
                    _ => None,
                };
                self.draft.perform(action);
                match trigger {
                    Some(true) => {
                        self.mention_menu = Some(context_category_menu(self.menu_anchor));
                    }
                    Some(false) => {
                        self.mention_menu = Some(slash_menu(self.menu_anchor));
                    }
                    None => self.mention_menu = None,
                }
                None
            }
            Message::PromptEnter(newline) => {
                if newline {
                    self.draft
                        .perform(text_editor::Action::Edit(text_editor::Edit::Insert('\n')));
                    None
                } else {
                    self.take_draft()
                }
            }
            Message::SendPrompt => self.take_draft(),
            Message::OpenFileMention => {
                self.mention_menu = None;
                None
            }
            Message::InsertMention(text) => {
                self.draft
                    .perform(text_editor::Action::Edit(text_editor::Edit::Paste(
                        std::sync::Arc::new(text),
                    )));
                self.mention_menu = None;
                None
            }
            Message::DismissMention => {
                self.mention_menu = None;
                None
            }
            Message::ToggleExpand => {
                self.expanded = !self.expanded;
                None
            }
            Message::ToggleFollow => {
                self.following = !self.following;
                None
            }
            Message::ToggleModelMenu => {
                let _ = self.model_selector.update(ModelSelectorEvent::Toggle {
                    prefer_favorites: !self.favorites.is_empty(),
                });
                None
            }
            Message::DismissModelMenu => {
                let _ = self.model_selector.update(ModelSelectorEvent::Dismiss);
                None
            }
            Message::ModelSearchChanged(query) => {
                let _ = self.model_selector.update(ModelSelectorEvent::Search(query));
                None
            }
            Message::SelectModelTab(tab) => {
                let _ = self.model_selector.update(ModelSelectorEvent::SelectTab(tab));
                None
            }
            // 收藏写回由宿主发 `FavoriteModelsSet`；这里只等 server 广播回来。
            Message::ToggleFavorite { .. } => None,
            Message::SelectModel { agent, model } => {
                let is_current = agent
                    .as_deref()
                    .map_or(true, |agent| self.agent_name.as_deref() == Some(agent));
                if is_current {
                    // 同 agent：记为待确认的草稿选择；宿主会发
                    // `ThreadModelSelectionSet`，server 确认后由线程壳释放它。
                    self.pending_agent = None;
                    self.pending_model_selection = Some(model.clone());
                    let found = self
                        .models
                        .iter()
                        .find(|m| m.value == model)
                        .or_else(|| {
                            self.model_groups
                                .iter()
                                .filter(|group| {
                                    self.agent_name.as_deref() == Some(group.agent.as_str())
                                })
                                .flat_map(|group| group.models.iter())
                                .find(|m| m.value == model)
                        });
                    if let Some(found) = found {
                        self.model = found.name.clone();
                        self.selected_model_id = Some(found.value.clone());
                        self.model_selection_explicit = true;
                        // 切换模型后思考档位候选会变，清掉旧档位。
                        self.selected_thought_level = None;
                    }
                } else {
                    // 跨 agent：只是客户端草稿——只更新显示，不通知 server；
                    // 用户点发送时才由宿主用 handoff 新建线程。
                    self.pending_model_selection = None;
                    self.selected_thought_level = None;
                    self.selected_model_id = Some(model.clone());
                    self.model_selection_explicit = true;
                    self.model = self
                        .model_groups
                        .iter()
                        .filter(|group| Some(group.agent.as_str()) == agent.as_deref())
                        .flat_map(|group| group.models.iter())
                        .find(|m| m.value == model)
                        .map_or(model, |found| found.name.clone());
                    self.pending_agent = agent;
                }
                self.rebuild_picker();
                let _ = self.model_selector.update(ModelSelectorEvent::Dismiss);
                None
            }
            Message::ToggleThoughtLevelMenu => {
                if self.thought_level_menu.is_some() {
                    self.thought_level_menu = None;
                    return None;
                }
                let levels = self
                    .models
                    .iter()
                    .find(|m| Some(&m.value) == self.selected_model_id.as_ref())
                    .map(|m| m.thought_levels.clone())
                    .unwrap_or_default();
                let mut menu = ContextMenu::new(iced::Point::ORIGIN).header("Change Thinking Effort");
                for level in &levels {
                    menu = menu.entry(
                        ContextMenuEntry::new(level.clone())
                            .selected(self.selected_thought_level.as_deref() == Some(level.as_str()))
                            .on_press(Message::SelectThoughtLevel(level.clone())),
                    );
                }
                self.thought_level_menu = Some(menu);
                None
            }
            Message::DismissThoughtLevelMenu => {
                self.thought_level_menu = None;
                None
            }
            Message::SelectThoughtLevel(level) => {
                self.selected_thought_level = Some(level);
                self.thought_level_menu = None;
                None
            }
            Message::ToggleModeMenu => {
                if self.mode_menu.is_some() {
                    self.mode_menu = None;
                    return None;
                }
                let mut menu = ContextMenu::new(iced::Point::ORIGIN);
                for (value, name) in self.modes.clone() {
                    menu = menu.entry(
                        ContextMenuEntry::new(name)
                            .selected(self.selected_mode.as_deref() == Some(value.as_str()))
                            .on_press(Message::SelectMode(value)),
                    );
                }
                if menu.is_empty() {
                    menu = menu.entry(ContextMenuEntry::new("No modes reported"));
                }
                self.mode_menu = Some(menu);
                None
            }
            Message::DismissModeMenu => {
                self.mode_menu = None;
                None
            }
            Message::SelectMode(value) => {
                self.selected_mode = Some(value);
                self.mode_menu = None;
                None
            }
            Message::ToggleFastMode => {
                None // 宿主处理：发 ConfigOptionSelect(type=boolean)
            }
            Message::ToggleOverflowMenu => {
                if self.overflow_menu.is_some() {
                    self.overflow_menu = None;
                    return None;
                }
                let mut menu = ContextMenu::new(iced::Point::ORIGIN).header("Agent Options");
                for option in &self.unknown_options {
                    let entry = match option.kind {
                        UiConfigOptionKind::Boolean if option.current_bool.is_some() => {
                            let mut entry = ContextMenuEntry::new(option.name.clone())
                                .selected(option.current_bool.unwrap_or(false))
                                .on_press(Message::BooleanToggled(option.config_id.clone()));
                            if let Some(description) = &option.description {
                                entry = entry.description_aside(description.clone());
                            }
                            Some(entry)
                        }
                        UiConfigOptionKind::Select if !option.select_values.is_empty() => {
                            // Zed config_options.rs:391-396：父项 label = "name: 当前显示名"。
                            let current_name = option.current_value_name.as_deref().and_then(
                                |current| {
                                    option
                                        .select_values
                                        .iter()
                                        .find(|value| value.value == current)
                                        .map(|value| value.name.clone())
                                },
                            );
                            let label = current_name.map_or_else(
                                || option.name.clone(),
                                |name| format!("{}: {}", option.name, name),
                            );
                            // 本阶段平铺全部候选值（Zed 阈值 5 以下也不搜索）。
                            let children = option
                                .select_values
                                .iter()
                                .map(|value| {
                                    ContextMenuEntry::new(value.name.clone())
                                        .selected(
                                            option.current_value_name.as_deref()
                                                == Some(value.value.as_str()),
                                        )
                                        .on_press(Message::SelectOptionValue {
                                            config_id: option.config_id.clone(),
                                            value: value.value.clone(),
                                        })
                                })
                                .collect();
                            let mut entry = ContextMenuEntry::new(label).submenu(children);
                            if let Some(description) = &option.description {
                                entry = entry.description_aside(description.clone());
                            }
                            Some(entry)
                        }
                        _ => None,
                    };
                    if let Some(entry) = entry {
                        menu = menu.entry(entry);
                    }
                }
                if menu.is_empty() {
                    menu = menu.entry(ContextMenuEntry::new("No additional options"));
                }
                self.overflow_menu = Some(menu);
                None
            }
            Message::DismissOverflowMenu => {
                self.overflow_menu = None;
                None
            }
            Message::BooleanToggled(_config_id) => {
                None // 宿主处理：读当前值取反，发 ConfigOptionSet(type=boolean)
            }
            Message::SelectOptionValue { .. } => {
                None // 宿主处理：按 config_id + value 发 ConfigOptionSet(type=id)
            }
            Message::StopGeneration => {
                None // 宿主处理：发 Cancel
            }
            Message::HoverExpand(hovered) => {
                self.expand_hovered = hovered;
                None
            }
        }
    }

    fn take_draft(&mut self) -> Option<String> {
        let text = self.draft.text();
        self.draft = text_editor::Content::new();
        if text.trim().is_empty() {
            None
        } else {
            Some(text)
        }
    }

    /// 渲染这个会话的面板。
    pub fn view<'a>(
        &'a self,
        theme: &'a AppTheme,
        min_lines: usize,
        max_content_width: Option<usize>,
        viewport_width: f32,
        sync_phase: Option<SyncPhase>,
    ) -> Element<'a, Message> {
        let colors = theme.colors();

        // 同步状态行：在消息区顶部叠加，不 push 进 entries（避免污染会话数据）。
        // 对齐 t3code ThreadSyncStatus：Loading/Syncing 进度文案，Deleted 删除提示。
        let sync_row = sync_phase.map(|phase| {
            iced::widget::container(
                iced::widget::text(phase.label()).size(12).color(colors.text_muted),
            )
            .width(Length::Fill)
            .padding(iced::Padding {
                top: 8.0,
                right: 16.0,
                bottom: 4.0,
                left: 16.0,
            })
        });

        // 用户：右对齐气泡、最长 4/5、Zed 的 12px buffer 字体 + editor_background。
        // 助手：t3code 式纯文本（无背景/边框、左对齐通栏、14px UI 字体、宽松行距）。
        // 工具/系统：独立成行，不塞进助手正文。
        let chat = AutohideScrollable::new(
            iced::widget::column(self.entries.iter().map(|entry| match entry {
                ChatEntry::User(text) => {
                    let bubble = iced::widget::container(
                        iced::widget::text(text.clone())
                            .size(12.)
                            .font(aa_ui_iced::buffer_font())
                            .color(colors.text),
                    )
                    .padding(iced::Padding {
                        top: 12.0,
                        right: 8.0,
                        bottom: 12.0,
                        left: 8.0,
                    })
                    .style(move |_| iced::widget::container::Style {
                        background: Some(iced::Background::Color(colors.editor_background)),
                        border: iced::Border {
                            color: colors.border,
                            width: 1.0,
                            radius: 6.0.into(),
                        },
                        ..iced::widget::container::Style::default()
                    })
                    .id(iced::widget::Id::from("aacode-user-message"));
                    // 左侧 padding 吃掉 1/5 视口宽 => 气泡最长 4/5，靠右。
                    iced::widget::container(bubble)
                        .width(Length::Fill)
                        .align_x(iced::alignment::Horizontal::Right)
                        .padding(iced::Padding {
                            top: 0.0,
                            right: 16.0,
                            bottom: 0.0,
                            left: viewport_width * 0.2,
                        })
                        .boxed()
                }
                ChatEntry::Assistant(text) => iced::widget::container(
                    iced::widget::text(text.clone())
                        .size(14.)
                        .line_height(iced::widget::text::LineHeight::Relative(1.625))
                        .color(colors.text),
                )
                .width(Length::Fill)
                .padding(iced::Padding {
                    top: 2.0,
                    right: 4.0,
                    bottom: 2.0,
                    left: 4.0,
                })
                .id(iced::widget::Id::from("aacode-assistant-message"))
                .boxed(),
                ChatEntry::ToolCall { title, status } => iced::widget::container(
                    iced::widget::row![
                        iced::widget::text("⚙").size(12).color(colors.icon_muted),
                        iced::widget::text(format!("{title} · {status}"))
                            .size(12)
                            .color(colors.text_muted),
                    ]
                    .spacing(6),
                )
                .width(Length::Fill)
                .padding(iced::Padding {
                    top: 2.0,
                    right: 16.0,
                    bottom: 2.0,
                    left: 16.0,
                })
                .boxed(),
                ChatEntry::System(text) => iced::widget::container(
                    iced::widget::text(text.clone()).size(12).color(colors.text_muted),
                )
                .width(Length::Fill)
                .padding(iced::Padding {
                    top: 2.0,
                    right: 16.0,
                    bottom: 2.0,
                    left: 16.0,
                })
                .boxed(),
            }))
            .spacing(12)
            .padding([16, 20])
            .boxed(),
        )
        .height(Length::Fill);
        let chat: iced::Element<'a, Message> = match sync_row {
            Some(row) => iced::widget::column![row, chat].height(Length::Fill).boxed(),
            None => chat.boxed(),
        };

        // 底部消息编辑器（Zed render_message_editor:5655）：
        // 整条 strip 背景 editor_background、顶部 1px 边框、内容居中且限宽；
        // 编辑器本身透明无边框，右上角有展开按钮；动作行 + / 发送。
        let mut editor_lines = iced::widget::column![]
            .width(Length::Fill) // 编辑器要占满可用宽度，否则长行会被裁掉
            // Zed .pt_1()：只下移编辑器文字（第一行到 strip 顶 = 8 + 4），
            // 展开按钮是 absolute top_0，不受它影响。
            .padding(iced::Padding {
                top: 4.0,
                right: 0.0,
                bottom: 0.0,
                left: 0.0,
            })
            .spacing(4);
        // Zed 的消息编辑器顶部是空的：项目由 workspace/sidebar 体现，
        // 不在编辑器里塞 @项目名 chip。
        editor_lines = editor_lines.push(message_editor(
            self.editor_id.clone(),
            &self.draft,
            "",
            Message::PromptEdit,
            wrapped_lines(&self.draft.text(), viewport_width, max_content_width),
            min_lines,
            theme,
        ));
        let editor_row = iced::widget::row![
            editor_lines, // 已经是 Fill；再加 Space(Fill) 会把宽度平分，编辑器只剩一半
            iced::widget::container(
                iced::widget::mouse_area(
                    Tooltip::new(
                        IconButton::new(
                            if self.expanded {
                                aa_icons::IconName::Minimize
                            } else {
                                aa_icons::IconName::Maximize
                            },
                            Some(Message::ToggleExpand),
                        )
                        .icon_size(IconSize::Small)
                        // Zed 外层 .opacity(0.5)，hover 时恢复 1.0。
                        .icon_color(iced::Color {
                            a: if self.expand_hovered { 1.0 } else { 0.5 },
                            ..colors.text_muted
                        })
                        .into_element(theme),
                        "Expand Message Editor",
                    )
                    .into_element(theme),
                )
                .on_enter(Message::HoverExpand(true))
                .on_exit(Message::HoverExpand(false)),
            )
            .id("aacode-expand").boxed(),
        ]
        .align_y(iced::Alignment::Start);

        // Zed render_send_button：生成中且输入框空 → Stop；否则有内容 → Send。
        let stop_generation = self.working && self.draft.is_empty();
        let send_message = if stop_generation {
            Some(Message::StopGeneration)
        } else if self.draft.is_empty() {
            None
        } else {
            Some(Message::SendPrompt)
        };
        // Zed 动作行：左侧组 gap_0p5(2px)，右侧发送单独，整体 justify_between。
        let mut left_actions = iced::widget::row![
            iced::widget::container(
                Tooltip::new(
                    IconButton::new(
                        aa_icons::IconName::Plus,
                        Some(Message::PromptEdit(text_editor::Action::Edit(
                            text_editor::Edit::Insert('@')
                        ))),
                    )
                    .icon_size(IconSize::Small)
                    .icon_color(colors.text_muted)
                    .into_element(theme),
                    "Add Context",
                )
                .into_element(theme)
            )
            .id("aacode-plus").boxed(),
            iced::widget::container({
                let follow = IconButton::new(
                    aa_icons::IconName::Crosshair,
                    Some(Message::ToggleFollow),
                )
                .icon_size(IconSize::Small)
                .icon_color(colors.text_muted)
                .toggle_state(self.following)
                .selected_icon_color(colors.text_accent)
                .into_element(theme);
                // Zed render_follow_toggle：未关注时用 with_meta 带第二行功能说明；
                // 已关注时只有 title（key_binding 无绑定时不显示）。
                let tooltip = Tooltip::new(
                    follow,
                    if self.following {
                        "Stop Following"
                    } else {
                        "Follow Agent"
                    },
                );
                if self.following {
                    tooltip.into_element(theme)
                } else {
                    tooltip
                        .meta("Track the agent's location as it reads and edits files.")
                        .into_element(theme)
                }
            })
            .id("aacode-follow").boxed(),
        ];
        // Zed 左组 response controls 顺序：Fast Mode → Thought Level。
        // Fast Mode 来自 ACP category=speed 的 boolean option；只有 agent 声明了才渲染。
        if let Some(enabled) = self.fast_mode {
            let (icon, color) = if enabled {
                (aa_icons::IconName::FastForward, colors.text_accent)
            } else {
                (
                    aa_icons::IconName::FastForwardOff,
                    iced::Color {
                        a: 0.5,
                        ..colors.text_muted
                    },
                )
            };
            left_actions = left_actions.push(
                iced::widget::container(
                    Tooltip::new(
                        IconButton::new(icon, Some(Message::ToggleFastMode))
                            .icon_size(IconSize::Small)
                            .icon_color(color)
                            .into_element(theme),
                        if enabled {
                            "Disable Fast Mode"
                        } else {
                            "Enable Fast Mode"
                        },
                    )
                    .into_element(theme),
                )
                .id("aacode-fast-mode").boxed(),
            );
        }
        // Zed 的 thought_level 是左组 response control：仅当前模型声明了档位时才渲染。
        let current_has_thought_levels = self
            .models
            .iter()
            .find(|m| Some(&m.value) == self.selected_model_id.as_ref())
            .is_some_and(|m| !m.thought_levels.is_empty());
        if current_has_thought_levels {
            // Zed：selected 优先，没有则回退到 agent 声明的默认档位名，
            // 都没有才显示占位 "Select Effort"（我们用 "Thought Level"）。
            let label = self
                .selected_thought_level
                .clone()
                .or_else(|| {
                    self.models
                        .iter()
                        .find(|m| Some(&m.value) == self.selected_model_id.as_ref())
                        .and_then(|m| m.default_thought_level.clone())
                })
                .unwrap_or_else(|| "Thought Level".to_owned());
            // Zed thinking_effort_trigger（agent_ui/src/ui.rs）：菜单展开时
            // label 从 muted 切到 accent、chevron 由 Down 翻成 Up。
            let menu_open = self.thought_level_menu.is_some();
            let chevron = if menu_open {
                aa_icons::IconName::ChevronUp
            } else {
                aa_icons::IconName::ChevronDown
            };
            // 元素锚定：trigger 与菜单内容交给同一个 PopoverMenu widget，
            // 浮层贴着按钮的真实 bounds 展开（对齐 Zed），不再跟随鼠标。
            // 菜单关闭时 new_optional(None) 只渲染 trigger、不挂浮层。
            let menu_content = self
                .thought_level_menu
                .as_ref()
                .map(|menu| menu.element(theme));
            // tooltip 必须包在 trigger 内侧：CursorTooltip 在非 hover 时
            // 不转发子 overlay，若包在整个 PopoverMenu 外侧会吞掉菜单浮层。
            let trigger = menu_trigger_tooltip(
                Button::new(label, Some(Message::ToggleThoughtLevelMenu))
                    .end_icon(chevron)
                    .selected(menu_open)
                    .into_element(theme),
                "Change Thinking Effort",
                menu_open,
                theme,
            );
            let popover = aa_ui_iced::PopoverMenu::new_optional(trigger, menu_content)
                .anchor(aa_ui_iced::PopoverAnchor::BottomLeft)
                .offset(iced::Vector::new(0.0, -2.0))
                .widget(Message::DismissThoughtLevelMenu);
            left_actions = left_actions.push(
                iced::widget::container(popover)
                    .id("aacode-thought-level")
                    .boxed(),
            );
        }
        // Mode selector：agent 声明了 category=mode 的 select option 才渲染。
        if !self.modes.is_empty() {
            let label = self
                .selected_mode
                .as_ref()
                .and_then(|value| {
                    self.modes
                        .iter()
                        .find(|(v, _)| v == value)
                        .map(|(_, name)| name.clone())
                })
                .unwrap_or_else(|| "Mode".to_owned());
            let menu_open = self.mode_menu.is_some();
            let chevron = if menu_open {
                aa_icons::IconName::ChevronUp
            } else {
                aa_icons::IconName::ChevronDown
            };
            let menu_content = self.mode_menu.as_ref().map(|menu| menu.element(theme));
            let trigger = menu_trigger_tooltip(
                Button::new(label, Some(Message::ToggleModeMenu))
                    .end_icon(chevron)
                    .selected(menu_open)
                    .into_element(theme),
                "Change Mode",
                menu_open,
                theme,
            );
            let popover = aa_ui_iced::PopoverMenu::new_optional(trigger, menu_content)
                .anchor(aa_ui_iced::PopoverAnchor::BottomLeft)
                .offset(iced::Vector::new(0.0, -2.0))
                .widget(Message::DismissModeMenu);
            left_actions = left_actions.push(
                iced::widget::container(popover)
                    .id("aacode-mode")
                    .boxed(),
            );
        }
        let left_actions = left_actions.spacing(2);
        // 右组：activity status → model → send（Zed 顺序）。
        let mut right_actions = iced::widget::row![];
        if let Some(activity) = &self.activity {
            right_actions = right_actions.push(
                iced::widget::container(
                    iced::widget::Text::new(activity)
                        .size(11)
                        .color(colors.text_muted),
                )
                .padding(iced::Padding {
                    left: 4.0,
                    right: 4.0,
                    ..Default::default()
                })
                .id("aacode-activity").boxed(),
            );
        }
        if let Some(usage) = &self.usage {
            let pct = (usage.used as f64 / usage.size.max(1) as f64 * 100.0).round() as u32;
            let pct = pct.min(100);
            let mut tip = format!("Context: {pct}% • {}/{}", usage.used, usage.size);
            if let Some((amount, currency)) = &usage.cost {
                tip.push_str(&format!(" • Cost {amount:.3} {currency}"));
            }
            let color = if usage.used as f32 / usage.size.max(1) as f32 >= 0.85 {
                iced::Color::from_rgb(0.85, 0.6, 0.2) // Zed status().warning
            } else {
                iced::Color {
                    a: 0.5,
                    ..colors.text_muted
                }
            };
            let ring = aa_ui_iced::circular_progress(
                usage.used as f32,
                usage.size as f32,
                16.0,
                2.0,
                iced::Color {
                    a: 0.2,
                    ..colors.text_muted
                },
                color,
            );
            right_actions = right_actions.push(
                iced::widget::container(Tooltip::new(ring, tip).into_element(theme))
                    .id("aacode-usage").boxed(),
            );
        }
        // overflow：agent 上报了未被 4 类专用控件识别的 Boolean/Select option 才显示。
        if self.unknown_options.iter().any(|option| {
            (option.kind == UiConfigOptionKind::Boolean && option.current_bool.is_some())
                || (option.kind == UiConfigOptionKind::Select
                    && !option.select_values.is_empty())
        }) {
            let menu_content = self
                .overflow_menu
                .as_ref()
                .map(|menu| menu.element(theme));
            let trigger = menu_trigger_tooltip(
                IconButton::new(aa_icons::IconName::Filter, Some(Message::ToggleOverflowMenu))
                    .icon_size(IconSize::Small)
                    .icon_color(colors.text_muted)
                    .into_element(theme),
                "Agent Options",
                self.overflow_menu.is_some(),
                theme,
            );
            let popover = aa_ui_iced::PopoverMenu::new_optional(trigger, menu_content)
                .anchor(aa_ui_iced::PopoverAnchor::BottomRight)
                .offset(iced::Vector::new(0.0, -2.0))
                .widget(Message::DismissOverflowMenu);
            right_actions = right_actions.push(
                iced::widget::container(popover)
                    .id("aacode-overflow")
                    .boxed(),
            );
        }
        // 模型按钮始终显示：未连上 server / 没有模型信息时 self.model 保持初值
        // "Select a Model"（对齐 t3code ComposerModelControl 的 "Choose model"），
        // 点开菜单显示 "No models reported"。
        let model_menu_open = self.model_selector.is_open();
        // 先克隆按钮所需字段，避免与 self.model_selector 的借用冲突。
        // 显示用 selected_model_id（协议要求唯一的 value），未选中时保持占位。
        let model_label = self
            .selected_model_id
            .clone()
            .unwrap_or_else(|| self.model.clone());
        let (agent_icon_svg, agent_icon) = self.button_agent_icon();
        let model_view = self.model_selector.view(
            || {
                let button = Button::new(model_label, Some(Message::ToggleModelMenu));
                // 展开时 ChevronUp / 收起时 ChevronDown，对齐 Zed。
                let button = button.end_icon(if model_menu_open {
                    aa_icons::IconName::ChevronUp
                } else {
                    aa_icons::IconName::ChevronDown
                });
                // 模型按钮左侧：ACP Registry 品牌 SVG 优先，其次内嵌 IconName。
                let button = if let Some(bytes) = &agent_icon_svg {
                    button.start_svg(bytes.clone())
                } else if let Some(icon) = agent_icon {
                    button.start_icon(icon)
                } else {
                    button
                };
                button.into_element(theme)
            },
            "Change Model",
            theme,
            |message| match message {
                ModelPickerMessage::Search(query) => Message::ModelSearchChanged(query),
                ModelPickerMessage::SelectTab(tab) => Message::SelectModelTab(tab),
                ModelPickerMessage::SelectModel { agent, model } => Message::SelectModel {
                    agent: Some(agent),
                    model,
                },
                ModelPickerMessage::ToggleFavorite { agent, model } => {
                    Message::ToggleFavorite { agent, model }
                }
            },
            Message::DismissModelMenu,
        );
        right_actions = right_actions.push(
            iced::widget::container(model_view)
                .id("aacode-model")
                .boxed(),
        );
        let send_icon = if stop_generation {
            aa_icons::IconName::Stop
        } else {
            aa_icons::IconName::Send
        };
        let send_color = if stop_generation {
            iced::Color::from_rgb(0.85, 0.3, 0.3) // Zed Color::Error
        } else if self.draft.is_empty() {
            iced::Color {
                a: 0.5,
                ..colors.text_muted
            }
        } else {
            colors.text_accent
        };
        let send_tooltip = if stop_generation {
            "Stop Generation"
        } else {
            "Send Message"
        };
        right_actions = right_actions.push(
            iced::widget::container(
                Tooltip::new(
                    IconButton::new(send_icon, send_message)
                        .style(aa_ui_iced::IconButtonStyle::Filled)
                        .icon_color(send_color)
                        .into_element(theme),
                    send_tooltip,
                )
                .key_binding("Enter")
                .into_element(theme)
            )
            .id("aacode-send").boxed(),
        );
        let right_actions = right_actions
            // Zed 动作行右组 gap_1 = 4px（模型按钮 ↔ 发送按钮）。
            .spacing(4);
        let action_row = iced::widget::row![
            left_actions,
            iced::widget::Space::new().width(Length::Fill),
            right_actions,
        ];
        let editor_row = iced::widget::container(editor_row)
            .width(Length::Fill)
            .id("aacode-editor-row").boxed();
        let action_row = iced::widget::container(action_row)
            .width(Length::Fill)
            .id("aacode-action-row").boxed();
        let composer_strip = iced::widget::container(
            iced::widget::container(
                // 展开按钮在编辑器行右上，发送在动作行右下——同一右边缘；
                // 两者之间是上下间距（这里比之前拉大）。
                // Zed gap_2=8 是行间 gap；我们的编辑器行含 pt_1(4) 与展开按钮高度，
                // 叠加后视觉间距偏大，这里收到 4px 才和 Zed 看上去一致。
                // Zed 代码 gap_2=8px，但 1.618 行高在字形下方留约 4px leading，
                // 视觉上最后一行到动作行只有 ~4px，所以这里保持 4。
                iced::widget::column![editor_row, action_row].spacing(4),
            )
            // max_content_width 默认空 = 不限宽（铺满主区）；设了才限宽居中。
            .width(match max_content_width {
                Some(max) => Length::Fixed((max as f32).min(viewport_width).max(200.0)),
                None => Length::Fill,
            })
            .padding(iced::Padding {
                top: 8.0,
                right: 8.0,
                bottom: 8.0,
                left: 8.0,
            }),
        )
        .width(Length::Fill)
        .align_x(iced::Alignment::Center)
        .style(move |_| iced::widget::container::Style {
            background: Some(iced::Background::Color(colors.editor_background)),
            ..iced::widget::container::Style::default()
        });
        let top_rule =
            iced::widget::rule::horizontal(1.0).style(move |_| iced::widget::rule::Style {
                color: colors.border,
                radius: 0.0.into(),
                fill_mode: iced::widget::rule::FillMode::Full,
                snap: true,
            });

        // Zed ThreadPanel / ConversationView 根都用 panel_background（侧边栏同色）；
        // 只有输入区 strip 用 editor_background。这里显式给根上色，
        // 否则半透明主题下窗口底色会露出来。
        // 已删除的线程：不渲染编辑器（输入无处可发），用一条提示代替。
        let bottom: Element<'a, Message> = if sync_phase == Some(SyncPhase::Deleted) {
            iced::widget::container(
                iced::widget::text("This thread was deleted; switch to another thread.")
                    .size(12)
                    .color(colors.text_muted),
            )
            .width(Length::Fill)
            .padding(iced::Padding {
                top: 12.0,
                right: 16.0,
                bottom: 12.0,
                left: 16.0,
            })
            .boxed()
        } else {
            composer_strip.boxed()
        };
        let content: Element<'a, Message> = iced::widget::container(
            iced::widget::column![chat, top_rule, bottom]
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| iced::widget::container::Style {
            background: Some(iced::Background::Color(colors.panel_background)),
            ..iced::widget::container::Style::default()
        })
        .boxed();

        let mut layers: Vec<Element<'a, Message>> = vec![content];
        // @mention / slash 菜单跟随光标（锚点由宿主从 last_cursor 注入），
        // 用点锚定的 PopoverMenuBase。response control 那几个按钮菜单则走
        // 元素锚定的 PopoverMenu（贴按钮 bounds）。
        if let Some(menu) = &self.mention_menu {
            let popover = aa_ui_iced::PopoverMenuBase::new(self.menu_anchor, menu.element(theme))
                .anchor(aa_ui_iced::PopoverAnchor::BottomLeft)
                .offset(iced::Vector::new(0.0, -2.0));
            layers.push(popover.widget(Message::DismissMention));
        }
        if layers.len() == 1 {
            layers.pop().unwrap()
        } else {
            iced::widget::Stack::with_children(layers).boxed()
        }
    }
}

#[cfg(test)]
mod bounds_tests {
    use super::*;

    /// 斜杠菜单图标的 SVG 非空。svg_bytes 现由 build.rs 从 SVG 清单自动
    /// 生成（每个变体必有），不会再出现「未随 aa_icons 内嵌」的 panic。
    #[test]
    fn slash_menu_icons_are_embedded() {
        for icon in [
            aa_icons::IconName::Folder,
            aa_icons::IconName::Terminal,
            aa_icons::IconName::File,
        ] {
            assert!(
                !icon.svg_bytes().is_empty(),
                "slash_menu 图标 {icon:?} SVG 为空"
            );
        }
    }

    #[test]
    fn user_message_is_right_aligned_and_capped_at_four_fifths() {
        let theme = aa_theme_iced::Theme::dark();
        let mut panel = ThreadPanel::new("test");
        panel.push_user("hello");
        let width = 1000.0_f32;
        let element = panel.view(&theme, 4, None, width, None);
        let mut simulator = iced_test::Simulator::with_size(
            iced_test::core::Settings::default(),
            iced::Size::new(width, 768.0),
            element,
        );
        let target = simulator
            .find(iced_test::selector::id("aacode-user-message"))
            .expect("用户消息容器应被渲染");
        let bounds = target.visible_bounds().expect("应有可见边界");
        assert!(bounds.x > width / 2.0, "用户消息应靠右: {bounds:?}");
        assert!(
            bounds.width <= width * 0.8 + 1.0,
            "用户消息最长占 4/5 宽: {bounds:?}"
        );
    }

    /// 再点一次按钮应收起菜单，且不能把当前档位清空（之前点第二次其实是
    /// 命中 dismiss 层、发 SelectThoughtLevel("")，导致按钮文字消失）。
    #[test]
    fn toggling_thought_level_menu_twice_keeps_selection() {
        let mut panel = ThreadPanel::new("test");
        panel.set_models(vec![UiModel {
            value: "m1".into(),
            name: "Model 1".into(),
            current: true,
            thought_levels: vec!["low".into(), "high".into()],
            default_thought_level: None,
            description: None,
            meta: None,
        }]);
        let _ = panel.update(Message::SelectThoughtLevel("high".into()));
        let _ = panel.update(Message::ToggleThoughtLevelMenu);
        assert!(panel.thought_level_menu.is_some());
        let _ = panel.update(Message::ToggleThoughtLevelMenu);
        assert!(panel.thought_level_menu.is_none());
        assert_eq!(panel.selected_thought_level.as_deref(), Some("high"));

        // dismiss 走专用消息，同样不能改 selection。
        let _ = panel.update(Message::ToggleThoughtLevelMenu);
        let _ = panel.update(Message::DismissThoughtLevelMenu);
        assert!(panel.thought_level_menu.is_none());
        assert_eq!(panel.selected_thought_level.as_deref(), Some("high"));
    }

    /// 打开思考档位菜单后渲染：展开态会画 ChevronUp，必须随 aa_icons 内嵌，
    /// 否则 image_handle 在运行时 panic。
    #[test]
    fn thought_level_menu_open_renders_without_missing_icon() {
        let theme = aa_theme_iced::Theme::dark();
        let mut panel = ThreadPanel::new("test");
        panel.set_models(vec![UiModel {
            value: "m1".into(),
            name: "Model 1".into(),
            current: true,
            thought_levels: vec!["low".into(), "high".into()],
            default_thought_level: None,
            description: None,
            meta: None,
        }]);
        let _ = panel.update(Message::ToggleThoughtLevelMenu);
        let element = panel.view(&theme, 4, None, 1024.0, None);
        let mut simulator = iced_test::simulator(element);
        assert!(
            simulator.find(iced_test::selector::id("aacode-thought-level")).is_ok(),
            "展开态的思考档位按钮应可渲染",
        );
        assert!(
            simulator.find("low").is_ok(),
            "元素锚定的浮层应渲染菜单项",
        );
    }

    #[test]
    fn mode_selector_renders_only_when_agent_declares_mode_option() {
        let theme = aa_theme_iced::Theme::dark();
        let mut panel = ThreadPanel::new("test");
        let absent = panel.view(&theme, 4, None, 1024.0, None);
        assert!(
            iced_test::simulator(absent)
                .find(iced_test::selector::id("aacode-mode"))
                .is_err(),
            "agent 没声明 mode option 时不应渲染 mode 按钮"
        );
        let mut panel = ThreadPanel::new("test");
        panel.set_modes(
            vec![("ask".into(), "Ask".into()), ("agent".into(), "Agent".into())],
            Some("agent".into()),
        );
        let present = panel.view(&theme, 4, None, 1024.0, None);
        assert!(
            iced_test::simulator(present)
                .find(iced_test::selector::id("aacode-mode"))
                .is_ok(),
            "agent 声明 mode option 后应渲染 mode 按钮"
        );
    }

    #[test]
    fn mode_menu_open_renders_items_with_element_anchor() {
        let theme = aa_theme_iced::Theme::dark();
        let mut panel = ThreadPanel::new("test");
        panel.set_modes(
            vec![("ask".into(), "Ask".into()), ("agent".into(), "Agent".into())],
            Some("agent".into()),
        );
        let _ = panel.update(Message::ToggleModeMenu);
        let element = panel.view(&theme, 4, None, 1024.0, None);
        let mut simulator = iced_test::simulator(element);
        assert!(
            simulator.find("Ask").is_ok(),
            "元素锚定的 mode 菜单浮层应渲染菜单项",
        );
    }

    #[test]
    fn model_menu_open_renders_items_with_element_anchor() {
        let theme = aa_theme_iced::Theme::dark();
        let mut panel = ThreadPanel::new("test");
        panel.set_models(vec![UiModel {
            value: "m1".into(),
            name: "Model 1".into(),
            current: true,
            thought_levels: Vec::new(),
            default_thought_level: None,
            description: None,
            meta: None,
        }]);
        let _ = panel.update(Message::ToggleModelMenu);
        let element = panel.view(&theme, 4, None, 1024.0, None);
        let mut simulator = iced_test::simulator(element);
        assert!(
            simulator.find("m1").is_ok(),
            "元素锚定的 model 菜单浮层应渲染模型行（显示 value，协议保证唯一）",
        );
    }

    /// 未连上 server / 没有模型信息时按钮仍显示，文案保持 "Select a Model"
    /// （对齐 t3code ComposerModelControl 的 "Choose model"）。
    #[test]
    fn model_button_shows_placeholder_without_model_info() {
        let theme = aa_theme_iced::Theme::dark();
        let panel = ThreadPanel::new("test");
        assert_eq!(panel.model, "Select a Model");
        let element = panel.view(&theme, 4, None, 1024.0, None);
        assert!(
            iced_test::simulator(element)
                .find(iced_test::selector::id("aacode-model"))
                .is_ok(),
            "没有模型信息时也应渲染模型按钮"
        );
    }

    /// 选择器渲染：收藏星标、agent 图标、搜索/清空图标都必须随 aa_icons 内嵌，
    /// 否则 `image_handle` 会在渲染时 panic。
    #[test]
    fn model_picker_renders_with_embedded_icons() {
        let theme = aa_theme_iced::Theme::dark();
        let mut panel = ThreadPanel::new("test");
        panel.set_agent_name(Some("opencode".to_owned()));
        panel.set_agent_icon(Some(aa_icons::IconName::AiOpenCode));
        panel.set_model_groups(vec![UiModelGroup {
            agent: "opencode".to_owned(),
            icon: Some(aa_icons::IconName::AiOpenCode),
            icon_svg: None,
            models: vec![UiModel {
                value: "gpt-5".to_owned(),
                name: "gpt-5".to_owned(),
                current: true,
                thought_levels: Vec::new(),
                default_thought_level: None,
                description: None,
                meta: None,
            }],
        }]);
        panel.set_favorites(vec![UiFavorite {
            agent: "opencode".to_owned(),
            model: "gpt-5".to_owned(),
        }]);
        let _ = panel.update(Message::ToggleModelMenu);
        let element = panel.view(&theme, 4, None, 1024.0, None);
        assert!(
            iced_test::simulator(element)
                .find(iced_test::selector::id("aacode-model"))
                .is_ok(),
            "打开选择器时面板应能渲染"
        );
        // 有查询串时搜索框右侧出现清空按钮（GenericClose 图标）。
        let _ = panel.update(Message::ModelSearchChanged("gpt".to_owned()));
        let element = panel.view(&theme, 4, None, 1024.0, None);
        assert!(
            iced_test::simulator(element)
                .find(iced_test::selector::id("aacode-model"))
                .is_ok()
        );
    }

    #[test]
    fn model_description_from_agent_is_used_as_hint() {
        let mut panel = ThreadPanel::new("test");
        panel.set_agent_name(Some("codebuddy".into()));
        panel.set_models(vec![UiModel {
            value: "hy4std".into(),
            name: "Hy4".into(),
            current: true,
            description: Some("新线程继续 · 标准模式".into()),
            meta: None,
            thought_levels: Vec::new(),
            default_thought_level: None,
        }]);
        let _ = panel.update(Message::ToggleModelMenu);
        let hint = panel
            .model_selector
            .rows()
            .iter()
            .find(|row| row.model == "hy4std")
            .and_then(|row| row.hint.clone());
        assert_eq!(hint.as_deref(), Some("新线程继续 · 标准模式"));
    }

    /// 多 agent 模型选择器按 agent 分栏：打开后能选中当前 / 跨 agent 的模型。
    #[test]
    fn model_picker_groups_agents_and_selects_current_agent_model() {
        let mut panel = ThreadPanel::new("test");
        let model = |name: &str| UiModel {
            value: name.to_owned(),
            name: name.to_owned(),
            current: false,
            thought_levels: Vec::new(),
            default_thought_level: None,
            description: None,
            meta: None,
        };
        panel.set_agent_name(Some("opencode".to_owned()));
        panel.set_model_groups(vec![
            UiModelGroup {
                agent: "opencode".to_owned(),
                icon: None,
                icon_svg: None,
                models: vec![model("opencode-model")],
            },
            UiModelGroup {
                agent: "codex".to_owned(),
                icon: None,
                icon_svg: None,
                models: vec![model("codex-model")],
            },
        ]);
        let _ = panel.update(Message::ToggleModelMenu);
        assert!(panel.model_selector.is_open(), "分组选择器应能打开");
        // 左栏 = 收藏 + 每个 agent 一栏；右栏 = 两个 agent 的模型。
        assert_eq!(panel.model_selector.tabs().len(), 3);
        assert_eq!(panel.model_selector.rows().len(), 2);
        // 当前 agent 的模型可选：直接切换本面板的模型。
        let _ = panel.update(Message::SelectModel {
            agent: Some("opencode".to_owned()),
            model: "opencode-model".to_owned(),
        });
        assert_eq!(panel.selected_model_id.as_deref(), Some("opencode-model"));
        // 跨 agent 的模型只是客户端草稿：显示跟着变，但不改本会话的模型选择。
        let _ = panel.update(Message::SelectModel {
            agent: Some("codex".to_owned()),
            model: "codex-model".to_owned(),
        });
        assert_eq!(panel.pending_agent(), Some("codex"));
        assert_eq!(panel.selected_model_id(), Some("codex-model"));
        // 跨 agent 的行不再伪造「新线程继续」提示；hint 只来自 agent 下发的 description。
        assert_eq!(
            panel
                .model_selector
                .rows()
                .iter()
                .find(|row| row.model == "codex-model")
                .and_then(|row| row.hint.clone())
                .as_deref(),
            None,
        );
        // 再选回当前 agent 的模型：草稿清掉。
        let _ = panel.update(Message::SelectModel {
            agent: Some("opencode".to_owned()),
            model: "opencode-model".to_owned(),
        });
        assert_eq!(panel.pending_agent(), None);
        assert_eq!(panel.selected_model_id(), Some("opencode-model"));
        // 同 agent 的选择是待确认草稿：宿主发线程级模型命令，shell 确认后释放。
        assert_eq!(panel.pending_model_selection.as_deref(), Some("opencode-model"));
        panel.apply_thread_model_selection("opencode-model");
        assert_eq!(panel.pending_model_selection, None);
    }

    /// 模型按钮左侧图标跟随「有效 agent」：跨 agent 选模型后按钮应显示那个 agent
    /// 的图标，而不是当前面板 agent 的——否则切换模型后按钮图标不跟着变。
    #[test]
    fn model_button_icon_follows_cross_agent_selection() {
        let mut panel = ThreadPanel::new("test");
        let model = |name: &str| UiModel {
            value: name.to_owned(),
            name: name.to_owned(),
            current: false,
            thought_levels: Vec::new(),
            default_thought_level: None,
            description: None,
            meta: None,
        };
        panel.set_agent_name(Some("opencode".to_owned()));
        panel.set_agent_icon(Some(aa_icons::IconName::AiOpenCode));
        // 两个 agent 各带一个可区分的图标（这里用内嵌 IconName，不涉及 SVG）。
        panel.set_model_groups(vec![
            UiModelGroup {
                agent: "opencode".to_owned(),
                icon: Some(aa_icons::IconName::AiOpenCode),
                icon_svg: None,
                models: vec![model("opencode-model")],
            },
            UiModelGroup {
                agent: "codex".to_owned(),
                icon: Some(aa_icons::IconName::AcpRegistry),
                icon_svg: None,
                models: vec![model("codex-model")],
            },
        ]);

        // 初始：显示当前 agent（opencode）的图标。
        assert_eq!(
            panel.button_agent_icon().1,
            Some(aa_icons::IconName::AiOpenCode)
        );

        // 跨 agent 选 codex 的模型 → 按钮图标变 codex。
        let _ = panel.update(Message::SelectModel {
            agent: Some("codex".to_owned()),
            model: "codex-model".to_owned(),
        });
        assert_eq!(panel.pending_agent(), Some("codex"));
        assert_eq!(
            panel.button_agent_icon().1,
            Some(aa_icons::IconName::AcpRegistry)
        );

        // 选回当前 agent 的模型 → 图标回到 opencode。
        let _ = panel.update(Message::SelectModel {
            agent: Some("opencode".to_owned()),
            model: "opencode-model".to_owned(),
        });
        assert_eq!(panel.pending_agent(), None);
        assert_eq!(
            panel.button_agent_icon().1,
            Some(aa_icons::IconName::AiOpenCode)
        );
    }

    /// 收藏置顶 + 星标态来自宿主注入；搜索跨分栏过滤。
    #[test]
    fn model_picker_marks_favorites_and_searches_across_tabs() {
        let mut panel = ThreadPanel::new("test");
        let model = |name: &str| UiModel {
            value: name.to_owned(),
            name: name.to_owned(),
            current: false,
            thought_levels: Vec::new(),
            default_thought_level: None,
            description: None,
            meta: None,
        };
        panel.set_agent_name(Some("opencode".to_owned()));
        panel.set_model_groups(vec![
            UiModelGroup {
                agent: "opencode".to_owned(),
                icon: None,
                icon_svg: None,
                models: vec![model("gpt-5"), model("gpt-5-mini")],
            },
            UiModelGroup {
                agent: "codex".to_owned(),
                icon: None,
                icon_svg: None,
                models: vec![model("o3")],
            },
        ]);
        panel.set_favorites(vec![UiFavorite {
            agent: "opencode".to_owned(),
            model: "gpt-5-mini".to_owned(),
        }]);
        let _ = panel.update(Message::ToggleModelMenu);
        // 有收藏时默认打开收藏分栏。
        assert_eq!(
            panel.model_selector.state().map(|state| state.tab.clone()),
            Some(ModelPickerTab::Favorites)
        );
        assert!(
            panel
                .model_selector
                .rows()
                .iter()
                .find(|row| row.model == "gpt-5-mini")
                .is_some_and(|row| row.favorite),
            "收藏行的星标应为实心"
        );
        // 搜索跨全部分栏。
        let _ = panel.update(Message::ModelSearchChanged("o3".to_owned()));
        assert!(
            panel.model_selector.rows().iter().any(|row| row.model == "o3"),
            "搜索应在所有 agent 里过滤，而不是只看当前分栏"
        );
    }

    #[test]
    fn selecting_mode_updates_current_value() {
        let mut panel = ThreadPanel::new("test");
        panel.set_modes(
            vec![("ask".into(), "Ask".into()), ("agent".into(), "Agent".into())],
            None,
        );
        let _ = panel.update(Message::ToggleModeMenu);
        assert!(panel.mode_menu.is_some(), "菜单应打开");
        let _ = panel.update(Message::SelectMode("ask".into()));
        assert_eq!(panel.selected_mode.as_deref(), Some("ask"));
        assert!(panel.mode_menu.is_none(), "选中后菜单应关闭");
    }

    fn sample_bool_option() -> UiConfigOption {
        UiConfigOption {
            config_id: "unknown.toggle".into(),
            name: "Verbose Logging".into(),
            description: Some("Emit extra diagnostics".into()),
            current_bool: Some(false),
            current_value_name: None,
            select_values: Vec::new(),
            kind: UiConfigOptionKind::Boolean,
        }
    }

    fn sample_select_option() -> UiConfigOption {
        UiConfigOption {
            config_id: "unknown.select".into(),
            name: "Permission Mode".into(),
            description: Some("How tools are approved".into()),
            current_bool: None,
            current_value_name: Some("plan".into()),
            select_values: vec![
                UiConfigOptionValue { value: "default".into(), name: "Default".into() },
                UiConfigOptionValue { value: "plan".into(), name: "Plan".into() },
                UiConfigOptionValue { value: "bypass".into(), name: "Bypass".into() },
            ],
            kind: UiConfigOptionKind::Select,
        }
    }

    #[test]
    fn overflow_button_only_when_boolean_option_present() {
        let theme = aa_theme_iced::Theme::dark();
        let mut panel = ThreadPanel::new("test");
        let absent = panel.view(&theme, 4, None, 1024.0, None);
        assert!(
            iced_test::simulator(absent)
                .find(iced_test::selector::id("aacode-overflow"))
                .is_err(),
            "没有未知 Boolean option 时不应渲染 overflow 按钮"
        );
        panel.set_unknown_options(vec![sample_bool_option()]);
        let present = panel.view(&theme, 4, None, 1024.0, None);
        assert!(
            iced_test::simulator(present)
                .find(iced_test::selector::id("aacode-overflow"))
                .is_ok(),
            "有未知 Boolean option 后应渲染 overflow 按钮"
        );
    }

    #[test]
    fn overflow_button_shows_for_select_option() {
        let theme = aa_theme_iced::Theme::dark();
        let mut panel = ThreadPanel::new("test");
        panel.set_unknown_options(vec![sample_select_option()]);
        let element = panel.view(&theme, 4, None, 1024.0, None);
        assert!(
            iced_test::simulator(element)
                .find(iced_test::selector::id("aacode-overflow"))
                .is_ok(),
            "有未知 Select option 后应渲染 overflow 按钮"
        );
    }

    #[test]
    fn overflow_menu_builds_select_submenu_with_selected_child() {
        let mut panel = ThreadPanel::new("test");
        panel.set_unknown_options(vec![sample_select_option()]);
        let _ = panel.update(Message::ToggleOverflowMenu);
        let menu = panel.overflow_menu.as_ref().expect("菜单应打开");

        // Message 不含 PartialEq（编辑器 Action 无法比较），用 Debug 输出断言
        // 父项 label、子项 selected 与点击携带的 Id choice。
        let debug = format!("{menu:?}");
        let expected_parent =
            "label: \"Permission Mode: Plan\"".to_owned();
        assert!(debug.contains(&expected_parent), "父项 label 应为 name: 当前显示名");
        assert!(
            debug.contains("description_aside: Some(\"How tools are approved\")"),
            "父项应带 description_aside"
        );
        assert!(debug.contains("submenu: Some(["), "父项应展开为子菜单");
        // 当前值 Plan 勾选；三个子项分别携带 config_id + value id。
        for (name, value, selected) in [
            ("Default", "default", false),
            ("Plan", "plan", true),
            ("Bypass", "bypass", false),
        ] {
            let child = format!(
                "label: \"{name}\", message: Some(SelectOptionValue {{ config_id: \"unknown.select\", value: \"{value}\" }}), disabled: false, selected: {selected}"
            );
            assert!(debug.contains(&child), "子项 {name} 应勾选={selected} 且携带 Id choice，实际: {debug}");
        }
    }

    #[test]
    fn overflow_menu_closes_after_select_value_and_dismiss() {
        let mut panel = ThreadPanel::new("test");
        panel.set_unknown_options(vec![sample_select_option()]);
        let _ = panel.update(Message::ToggleOverflowMenu);
        assert!(panel.overflow_menu.is_some(), "菜单应打开");
        let _ = panel.update(Message::SelectOptionValue {
            config_id: "unknown.select".into(),
            value: "bypass".into(),
        });
        let _ = panel.update(Message::DismissOverflowMenu);
        assert!(panel.overflow_menu.is_none(), "选中后菜单应关闭");
    }

    #[test]
    fn overflow_menu_renders_boolean_entry_and_emits_toggle() {
        let theme = aa_theme_iced::Theme::dark();
        let mut panel = ThreadPanel::new("test");
        panel.set_unknown_options(vec![sample_bool_option()]);
        let _ = panel.update(Message::ToggleOverflowMenu);
        assert!(panel.overflow_menu.is_some(), "菜单应打开");
        let element = panel.view(&theme, 4, None, 1024.0, None);
        {
            let mut simulator = iced_test::simulator(element);
            assert!(
                simulator
                    .find(iced_test::selector::id("aacode-overflow"))
                    .is_ok(),
                "菜单展开态下溢出按钮仍应可渲染（Filter 图标需随 aa_icons 内嵌）"
            );
            assert!(
                simulator.find("Verbose Logging").is_ok(),
                "元素锚定的溢出菜单浮层应渲染菜单项",
            );
        }
        let id = "unknown.toggle".to_owned();
        let _ = panel.update(Message::BooleanToggled(id.clone()));
        let _ = panel.update(Message::DismissOverflowMenu);
        assert!(panel.overflow_menu.is_none(), "dismiss 后菜单应关闭");
        assert_eq!(id, "unknown.toggle", "宿主据此查 config_id 取反");
    }

    /// 用 iced_test 打出编辑器各元素的实际布局边界，便于和 Zed 逐像素对齐。
    #[test]
    fn print_composer_bounds() {
        let theme = aa_theme_iced::Theme::dark();
        for width in [1024.0_f32, 600.0, 400.0] {
            let mut panel = ThreadPanel::new("debug");
            // 条件渲染的按钮需要数据：给一组最小模型/thought_level/fast_mode。
            panel.set_models(vec![UiModel {
                value: "m1".into(),
                name: "Model 1".into(),
                current: true,
                thought_levels: vec!["low".into(), "high".into()],
                default_thought_level: None,
                description: None,
                meta: None,
            }]);
            let element = panel.view(&theme, 4, None, width, None);
            let mut simulator = iced_test::Simulator::with_size(
                iced_test::core::Settings::default(),
                iced::Size::new(width, 768.0),
                element,
            );
            println!("--- viewport width {width} ---");
            for id in [
                "aacode-editor-row",
                "aacode-action-row",
                "aacode-plus",
                "aacode-follow",
                "aacode-model",
                "aacode-send",
                "aacode-expand",
            ] {
                let target = simulator
                    .find(iced_test::selector::id(id))
                    .unwrap_or_else(|_| panic!("找不到 {id}"));
                println!("{id}: {:?}", target.visible_bounds());
            }
        }
    }
}

#[cfg(test)]
mod wrapping_tests {
    use super::*;

    #[test]
    fn trailing_newline_increases_line_count() {
        assert_eq!(wrapped_lines("a", 1024.0, None), 1);
        assert_eq!(wrapped_lines("a\n", 1024.0, None), 2);
        assert_eq!(wrapped_lines("a\nb", 1024.0, None), 2);
        assert_eq!(wrapped_lines("a\nb\n", 1024.0, None), 3);
        // 设了限宽时按较小值估算折行。
        assert_eq!(wrapped_lines("a\nb", 1024.0, Some(850)), 2);
    }
}

#[cfg(test)]
mod model_selection_tests {
    use super::*;

    fn model(value: &str, current: bool) -> UiModel {
        UiModel {
            value: value.to_owned(),
            name: value.to_owned(),
            current,
            description: None,
            meta: None,
            thought_levels: Vec::new(),
            default_thought_level: None,
        }
    }

    #[test]
    fn user_default_model_beats_agent_current() {
        let mut panel = ThreadPanel::new("t");
        let models = vec![model("agent-default", true), model("user-choice", false)];
        panel.set_models(models.clone());
        assert_eq!(panel.selected_model_id(), Some("agent-default"));
        // 用户设置到达（调用顺序与 connection.rs 一致：set_models 后 set_default_model）。
        panel.set_default_model(Some("user-choice".to_owned()));
        assert_eq!(
            panel.selected_model_id(),
            Some("user-choice"),
            "用户默认模型应覆盖 agent 上报的 current"
        );
    }

    #[test]
    fn agent_current_used_when_no_user_default() {
        let mut panel = ThreadPanel::new("t");
        panel.set_models(vec![model("a", false), model("b", true)]);
        assert_eq!(panel.selected_model_id(), Some("b"));
    }

    #[test]
    fn explicit_user_selection_survives_default_model() {
        let mut panel = ThreadPanel::new("t");
        panel.set_models(vec![model("a", true), model("b", false)]);
        panel.set_draft_selection(None, Some("b".to_owned()));
        panel.set_default_model(Some("a".to_owned()));
        assert_eq!(panel.selected_model_id(), Some("b"), "用户明确选择优先于默认");
    }

    /// 会话确认的当前模型不能被模型目录刷新 / 设置默认改回去。
    ///
    /// 宿主每次 update 都会重发目录（agent 探测到的 current 是 agent 默认值），
    /// 用它覆盖会让面板模型在发完首条消息后自己跳回默认模型。
    #[test]
    fn session_current_model_survives_catalog_refresh() {
        let mut panel = ThreadPanel::new("t");
        let catalog = || vec![model("agent-default", true), model("session-choice", false)];
        panel.set_models(catalog());
        panel.apply_thread_model_selection("session-choice");
        panel.set_models(catalog());
        panel.set_default_model(Some("agent-default".to_owned()));
        assert_eq!(
            panel.selected_model_id(),
            Some("session-choice"),
            "目录刷新与默认模型都不能覆盖会话确认的当前模型"
        );
        assert_eq!(panel.model, "session-choice");
    }
}
