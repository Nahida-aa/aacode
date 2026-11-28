//! 窗口壳：侧边栏开关 + 布局，对应 Zed `MultiWorkspace`。
//!
//! 第一版只管「哪侧开着、多宽、停哪侧」，不持有 thread 内容。
//! iced 没有绝对定位，侧边栏与主区是 flow 布局的兄弟节点。

pub mod multi_workspace;

pub use multi_workspace::{
    MultiWorkspace, NoSidebarMessage, PlaceholderSidebar, Sidebar, SidebarRenderState, SidebarSide,
    SIDEBAR_RESIZE_HANDLE_SIZE,
    SidebarViews,
};
