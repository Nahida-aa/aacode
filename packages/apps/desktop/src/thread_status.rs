//! 线程行右侧状态：语义直接对齐 t3code 的 `SidebarThreadStatus`。
//!
//! t3code 有 9 种（approval / input / request / preparing / working /
//! waiting / failed / limited / ready）。我们只针对 ACP，所以 `request`
//! （guest 消息）和 `limited`（用量限额）暂时没有数据源，但枚举保留，
//! 方便后续接上。

use aa_theme_iced::Theme as AppTheme;
use iced::Color;
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThreadStatus {
    Approval,
    Input,
    /// t3code 的 guest 消息；我们只针对 ACP，暂无数据源。
    #[allow(dead_code)]
    Request,
    /// t3code 的 run 准备阶段；ACP 侧没有对应上报。
    #[allow(dead_code)]
    Preparing,
    Working,
    Waiting,
    Failed,
    /// t3code 的用量限额；暂无数据源。
    #[allow(dead_code)]
    Limited,
    #[default]
    Ready,
}

impl ThreadStatus {
    /// 列表上显示的文案（对齐 t3code 的 UI 源串）。
    pub fn label(self) -> &'static str {
        match self {
            Self::Approval => "Approval",
            Self::Input => "Input",
            Self::Request => "Request",
            Self::Preparing => "Preparing",
            Self::Working => "Working",
            Self::Waiting => "Waiting",
            Self::Failed => "Failed",
            Self::Limited => "Limited",
            Self::Ready => "Ready",
        }
    }

    /// 没有图标资源，用字形近似 t3code 的 lucide 图标。
    pub fn glyph(self) -> &'static str {
        match self {
            Self::Approval => "◈",
            Self::Input => "?",
            Self::Request => "@",
            Self::Preparing => "◐",
            Self::Working => "▶",
            Self::Waiting => "◌",
            Self::Failed => "!",
            Self::Limited => "!",
            Self::Ready => "✓",
        }
    }

    /// 语义色，沿用主题的状态令牌。
    pub fn color(self, theme: &AppTheme) -> Color {
        let colors = theme.colors();
        let status = theme.status();
        match self {
            Self::Approval | Self::Limited => status.warning,
            Self::Input => colors.text_accent,
            Self::Request => colors.icon_muted,
            Self::Preparing | Self::Working => status.info,
            Self::Waiting => colors.text_muted,
            Self::Failed => status.error,
            Self::Ready => colors.icon_muted,
        }
    }

    /// 是否需要显示计时（t3code 给 preparing / working / waiting 显示 WorkingDuration）。
    pub fn shows_duration(self) -> bool {
        matches!(self, Self::Preparing | Self::Working | Self::Waiting)
    }
}

/// ACP agent 名字 → 行首字形。内置几个常见名字，其余取首字母。
pub fn agent_glyph(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() {
        "zed" => "◆".into(),
        "opencode" => "⬡".into(),
        "claude" => "✳".into(),
        "aacode" => "✦".into(),
        _ => name
            .chars()
            .next()
            .map(|c| c.to_ascii_uppercase().to_string())
            .unwrap_or_else(|| "✦".into()),
    }
}

/// server 平台 → 环境字形（对应 t3code 的 EnvironmentMachineKind 图标）。
pub fn environment_glyph(platform: Option<&str>) -> &'static str {
    match platform.unwrap_or_default().to_ascii_lowercase().as_str() {
        "linux" => "◧",
        "wsl" => "◫",
        "darwin" | "macos" | "mac" => "◈",
        "windows" => "▦",
        "cloud" => "☁",
        _ => "▣",
    }
}

/// `SystemTime` → "now" / "2m" / "3h" / "5d"。
pub fn format_duration_since(since: SystemTime) -> String {
    let Ok(elapsed) = since.elapsed() else {
        return "now".into();
    };
    let seconds = elapsed.as_secs();
    if seconds < 60 {
        "now".into()
    } else if seconds < 3600 {
        format!("{}m", seconds / 60)
    } else if seconds < 86400 {
        format!("{}h", seconds / 3600)
    } else {
        format!("{}d", seconds / 86400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_labels_follow_t3code() {
        assert_eq!(ThreadStatus::Approval.label(), "Approval");
        assert_eq!(ThreadStatus::Input.label(), "Input");
        assert_eq!(ThreadStatus::Working.label(), "Working");
        assert_eq!(ThreadStatus::Waiting.label(), "Waiting");
        assert_eq!(ThreadStatus::Ready.label(), "Ready");
    }

    #[test]
    fn known_agents_get_distinct_glyphs() {
        assert_eq!(agent_glyph("zed"), "◆");
        assert_eq!(agent_glyph("opencode"), "⬡");
        assert_eq!(agent_glyph("custom-agent"), "C");
    }

    #[test]
    fn duration_is_compact() {
        let now = SystemTime::now();
        assert_eq!(format_duration_since(now), "now");
        assert_eq!(
            format_duration_since(now - std::time::Duration::from_secs(125)),
            "2m"
        );
    }
}
