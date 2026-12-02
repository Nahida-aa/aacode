//! 模型选择器浮层 —— 对应 Zed `ModelSelectorPopover`（agent_ui/src/model_selector_popover.rs）。
//!
//! 封装 trigger 按钮 + popover 的 UI 状态与渲染：open/close、搜索文本、
//! 分栏切换、两栏数据（由宿主 rebuild 后喂入）。session 副作用（选模型、
//! 写收藏）仍由宿主 AgentPanel 处理——本组件只抛意图消息。

use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{
    ModelPickerMessage, ModelPickerRow, ModelPickerState, ModelPickerTab,
    ModelPickerTabItem, PopoverAnchor, PopoverMenuBase, Tooltip, model_picker,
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

    /// 包装 trigger：菜单打开时不挂 tooltip（光标仍在按钮上，CursorTooltip
    /// 会保持 Open），与 Zed `trigger_with_tooltip` 的 when(!open) 一致。
    /// 按钮本身（label/icon/SVG/on_press）由宿主构造后传入。
    pub fn view_trigger<'a, Message: Clone + 'a>(
        &'a self,
        trigger: impl Into<iced::Element<'a, Message>>,
        label: &'static str,
        theme: &'a AppTheme,
    ) -> iced::Element<'a, Message> {
        let trigger = trigger.into();
        if self.is_open() {
            trigger
        } else {
            Tooltip::new(trigger, label).into_element(theme)
        }
    }

    /// 渲染覆盖层（菜单打开时）；`on_message` 把 ModelPickerMessage 转成宿主 Message。
    pub fn view_overlay<'a, Message: Clone + 'a>(
        &'a self,
        theme: &'a AppTheme,
        on_message: impl Fn(ModelPickerMessage) -> Message + 'a,
        on_dismiss: Message,
    ) -> Option<iced::Element<'a, Message>> {
        let state = self.state.as_ref()?;
        // PopoverMenuBase::widget_chrome 提供浮层外观（背景/边框/阴影），
        // 对齐 Zed Picker 的 elevation_3。
        Some(
            PopoverMenuBase::new(
                self.anchor,
                model_picker(state, &self.tabs, &self.rows, theme, on_message),
            )
            .anchor(PopoverAnchor::BottomRight)
            .offset(iced::Vector::new(0.0, -2.0))
            .widget_chrome(theme, on_dismiss),
        )
    }
}
