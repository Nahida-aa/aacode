//! 模型选择器浮层 —— 对应 Zed `ModelSelectorPopover`（agent_ui/src/model_selector_popover.rs）。
//!
//! 封装 trigger 按钮 + popover 的 UI 状态与渲染：open/close、搜索文本、
//! 分栏切换、两栏数据（由宿主 rebuild 后喂入）。session 副作用（选模型、
//! 写收藏）仍由宿主 AgentPanel 处理——本组件只抛意图消息。

use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{
    ModelPickerMessage, ModelPickerRow, ModelPickerState, ModelPickerTab,
    ModelPickerTabItem, PopoverAnchor, PopoverMenu, Tooltip, model_picker,
};
use iced::Point;

/// 组件自身的消息（宿主用 `Message::*` 包一层后交给 AgentPanel 的 update）。
#[derive(Debug, Clone)]
pub enum Event {
    Toggle { prefer_favorites: bool },
    Dismiss,
    Search(String),
    SelectTab(ModelPickerTab),
}

/// 一个模型选择器的 UI 单元。
#[derive(Debug, Clone)]
pub struct ModelSelectorPopover {
    /// `Some` = 菜单打开。
    state: Option<ModelPickerState>,
    /// 左栏分栏 / 右栏行（由宿主 rebuild 后喂入，避免每帧构造借用）。
    tabs: Vec<ModelPickerTabItem>,
    rows: Vec<ModelPickerRow>,
    /// 触发按钮的锚点（窗口坐标，宿主从 last_cursor 注入）。
    anchor: Point,
}

impl Default for ModelSelectorPopover {
    fn default() -> Self {
        Self {
            state: None,
            tabs: Vec::new(),
            rows: Vec::new(),
            anchor: Point::ORIGIN,
        }
    }
}

impl ModelSelectorPopover {
    pub fn new() -> Self {
        Self::default()
    }

    /// 菜单是否打开。
    pub fn is_open(&self) -> bool {
        self.state.is_some()
    }

    /// 宿主重建了分栏/行数据后喂入。
    pub fn set_data(&mut self, tabs: Vec<ModelPickerTabItem>, rows: Vec<ModelPickerRow>) {
        self.tabs = tabs;
        self.rows = rows;
    }

    /// 设置锚点（宿主在触发菜单时从光标位置注入）。
    pub fn set_anchor(&mut self, anchor: Point) {
        self.anchor = anchor;
    }

    /// 当前状态（测试/调试用）。
    pub fn state(&self) -> Option<&ModelPickerState> {
        self.state.as_ref()
    }

    /// 分栏数据（测试/调试用）。
    pub fn tabs(&self) -> &[ModelPickerTabItem] {
        &self.tabs
    }

    /// 行数据（测试/调试用）。
    pub fn rows(&self) -> &[ModelPickerRow] {
        &self.rows
    }

    /// 处理组件自身消息；返回 `Some(Event)` 表示需要宿主处理副作用。
    pub fn update(&mut self, message: Event) -> Option<Event> {
        match message {
            Event::Toggle { prefer_favorites } => {
                if self.state.take().is_some() {
                    None
                } else {
                    // 有收藏先落 Favorites，否则落当前 agent。
                    let tab = if prefer_favorites {
                        ModelPickerTab::Favorites
                    } else {
                        self.tabs
                            .iter()
                            .find(|item| item.tab != ModelPickerTab::Favorites)
                            .map(|item| item.tab.clone())
                            .unwrap_or(ModelPickerTab::Favorites)
                    };
                    self.state = Some(ModelPickerState {
                        query: String::new(),
                        tab,
                    });
                    Some(Event::Toggle { prefer_favorites })
                }
            }
            Event::Dismiss => {
                self.state = None;
                None
            }
            Event::Search(query) => {
                if let Some(state) = &mut self.state {
                    state.query = query;
                }
                None
            }
            Event::SelectTab(tab) => {
                if let Some(state) = &mut self.state {
                    state.tab = tab;
                    state.query.clear();
                }
                None
            }
        }
    }

    /// 渲染 trigger + 元素锚定浮层（单一 Element）。
    /// `build_trigger` 由宿主构造按钮本体（label/icon/SVG/on_press），
    /// 这里负责 tooltip（菜单打开时不挂）与浮层定位。
    pub fn view<'a, Message: Clone + 'a>(
        &'a self,
        build_trigger: impl FnOnce() -> iced::Element<'a, Message>,
        label: &'static str,
        theme: &'a AppTheme,
        on_message: impl Fn(ModelPickerMessage) -> Message + 'a,
        on_dismiss: Message,
    ) -> iced::Element<'a, Message> {
        // tooltip 必须包在 trigger 内侧（CursorTooltip 非 hover 不转发子 overlay）。
        let trigger = build_trigger();
        let trigger = if self.is_open() {
            trigger
        } else {
            Tooltip::new(trigger, label).into_element(theme)
        };
        let menu_content = self.state.as_ref().map(|state| {
            model_picker(state, &self.tabs, &self.rows, theme, on_message)
        });
        PopoverMenu::new_optional(trigger, menu_content)
            .anchor(PopoverAnchor::BottomRight)
            .offset(iced::Vector::new(0.0, -2.0))
            // Zed Picker 默认最大高度 Rems(24) ≈ 384px；超过则滚动，
            // 避免 Length::Fill 的内容在浮层布局时撑到整个窗口高。
            .max_height(384.0)
            // 浮层 chrome 默认 py(4)/px(0)：Length::Fill 的竖线只填到 padding
            // 内部，上下各留 4px。Picker 布局贴边，故把 padding 清零。
            .p(0.0)
            .widget_chrome(theme, on_dismiss)
    }
}
