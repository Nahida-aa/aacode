//! 线程行右侧状态：语义直接对齐 t3code 的 `SidebarThreadStatus`。
//!
//! t3code 有 9 种（approval / input / request / preparing / working /
//! waiting / failed / limited / ready）。我们只针对 ACP，所以 `request`
//! （guest 消息）和 `limited`（用量限额）暂时没有数据源，但枚举保留，
//! 方便后续接上。

use iced::widget::Widget;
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
    /// 连接中（t3code topStatus 的 connection 态，优先于 run 状态）。
    Connecting,
    /// 已断开（t3code 的 disconnected/offline）。
    Offline,
    #[default]
    Ready,
}

/// 侧边栏显示状态：pending 请求优先，其次活动 run 状态，最后回退到最新 run 结果。
/// 对齐 t3code `models.ts:292` 的 `activityRunStatus ?? status` 投影规则。
pub fn sidebar_status(meta: &acp_types::ThreadShell) -> ThreadStatus {
    match meta.pending_request.as_ref().map(|request| request.kind.as_str()) {
        Some("approval") => ThreadStatus::Approval,
        Some("input") => ThreadStatus::Input,
        _ => match meta.activity_run_status {
            Some(acp_types::ActivityRunStatus::Preparing) => ThreadStatus::Preparing,
            Some(acp_types::ActivityRunStatus::Starting) => ThreadStatus::Working,
            Some(acp_types::ActivityRunStatus::Running) => ThreadStatus::Working,
            Some(acp_types::ActivityRunStatus::Waiting) => ThreadStatus::Waiting,
            None => ThreadStatus::from(meta.status),
        },
    }
}

impl From<ThreadStatus> for acp_types::ThreadStatus {
    fn from(status: ThreadStatus) -> Self {
        match status {
            ThreadStatus::Approval => Self::Approval,
            ThreadStatus::Input => Self::Input,
            ThreadStatus::Request => Self::Request,
            ThreadStatus::Preparing => Self::Preparing,
            ThreadStatus::Working => Self::Working,
            ThreadStatus::Waiting => Self::Waiting,
            ThreadStatus::Failed => Self::Failed,
            ThreadStatus::Limited => Self::Limited,
            // 连接态不是 run 状态，回落 Ready（仅用于展示侧转换，run 语义不丢失）。
            ThreadStatus::Connecting | ThreadStatus::Offline => Self::Ready,
            ThreadStatus::Ready => Self::Ready,
        }
    }
}

impl From<acp_types::ThreadStatus> for ThreadStatus {
    fn from(status: acp_types::ThreadStatus) -> Self {
        match status {
            acp_types::ThreadStatus::Approval => Self::Approval,
            acp_types::ThreadStatus::Input => Self::Input,
            acp_types::ThreadStatus::Request => Self::Request,
            acp_types::ThreadStatus::Preparing => Self::Preparing,
            acp_types::ThreadStatus::Working => Self::Working,
            acp_types::ThreadStatus::Waiting => Self::Waiting,
            acp_types::ThreadStatus::Failed => Self::Failed,
            acp_types::ThreadStatus::Limited => Self::Limited,
            acp_types::ThreadStatus::Ready => Self::Ready,
        }
    }
}

impl ThreadStatus {
    /// 列表上显示的文案（对齐 t3code 的 UI 源串）。
    pub fn label(self) -> &'static str {
        match self {
            Self::Approval => "Approval",
            Self::Input => "Input",
            Self::Request => "Request",
            Self::Preparing => "Setting up",
            Self::Working => "Working",
            Self::Waiting => "Waiting",
            Self::Failed => "Failed",
            Self::Limited => "Limited",
            Self::Connecting => "Connecting",
            Self::Offline => "Offline",
            Self::Ready => "",
        }
    }


    /// t3code `TopStatusIcon` 的同款 lucide 图标。
    pub fn icon(self) -> Option<aa_icons::IconName> {
        use aa_icons::IconName;
        Some(match self {
            Self::Approval => IconName::ShieldQuestion,
            Self::Input => IconName::MessageCircleQuestion,
            Self::Request => IconName::UserRound,
            Self::Preparing | Self::Working => IconName::CircleDashed,
            Self::Waiting => IconName::CircleDotDashed,
            Self::Failed | Self::Limited => IconName::CircleAlert,
            Self::Connecting | Self::Offline => IconName::Unplug,
            Self::Ready => return None,
        })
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
            Self::Connecting | Self::Offline => colors.text_muted,
            Self::Ready => colors.icon_muted,
        }
    }

    /// 是否需要显示计时（t3code 给 preparing / working / waiting 显示 WorkingDuration）。
    pub fn shows_duration(self) -> bool {
        matches!(
            self,
            Self::Preparing | Self::Working | Self::Waiting
        )
    }
}

/// 设备类型（不是 OS）→ t3code 同款 EnvironmentMachineIcon。
/// 集合与 t3code 的 kind 一致：server / cloud / linux / desktop / laptop /
/// mac-mini / mac-studio；未知回退 server（与它的 resolveEnvironmentMachineKind 一致）。
pub fn server_icon(machine: Option<&str>) -> aa_icons::IconName {
    use aa_icons::IconName;
    match machine.unwrap_or_default().to_ascii_lowercase().as_str() {
        "linux" => IconName::Linux,
        "cloud" => IconName::MachineCloud,
        "desktop" => IconName::MachineDesktop,
        "laptop" => IconName::MachineLaptop,
        "mac-mini" => IconName::MachineMacMini,
        "mac-studio" => IconName::MachineMacStudio,
        _ => IconName::MachineServer,
    }
}

/// ACP Registry 的 agent id → 品牌图标。
///
/// 只认 registry 的稳定 id；用户自定义 agent 的名字/命令不参与猜品牌。
pub fn agent_icon(id: &str) -> Option<aa_icons::IconName> {
    use aa_icons::IconName;
    match id.to_ascii_lowercase().as_str() {
        "zed" => Some(IconName::AiZed),
        "opencode" | "opencode-v2" => Some(IconName::AiOpenCode),
        "claude-acp" => Some(IconName::AiClaude),
        "codex-acp" => Some(IconName::AiOpenAi),
        "gemini" => Some(IconName::AiGemini),
        "antigravity-acp" => Some(IconName::AiGoogle),
        "github-copilot-cli" => Some(IconName::Copilot),
        "mistral-vibe" => Some(IconName::AiMistral),
        "grok-build" => Some(IconName::AiXAi),
        _ => None,
    }
}

/// 设置列表里的 agent provider 图标，按来源只分两种：
/// - Registry（含 PATH 自动发现）：按 registry agent id 取品牌图标，未知品牌用通用 ACP glyph；
/// - 用户自定义 ACP（Local）：一律通用 ACP glyph（不按名字或命令猜品牌）。
pub fn agent_descriptor_icon(agent: &acp_types::AgentProvider) -> aa_icons::IconName {
    if agent.source == acp_types::AgentSource::Registry {
        agent_icon(&agent.agent_id).unwrap_or(aa_icons::IconName::AcpRegistry)
    } else {
        aa_icons::IconName::AcpRegistry
    }
}

/// 模型按钮左侧图标：有品牌用品牌图标，无品牌用 ACP 通用 glyph
/// （t3code `ProviderIcon` 的无品牌 fallback 同款做法）。
pub fn agent_button_icon(name: &str) -> aa_icons::IconName {
    agent_icon(name).unwrap_or(aa_icons::IconName::AcpRegistry)
}

/// t3code 的无图标 fallback：最多两个词的首字母并大写。
pub fn agent_initials(name: &str) -> String {
    name.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(2)
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_ascii_uppercase().to_string(),
                None => String::new(),
            }
        })
        .collect()
}

/// `SystemTime` → "5s" / "2m" / "3h 4m"（对齐 t3code `formatWorkingDurationLabel`）。
pub fn format_duration_since(since: SystemTime) -> String {
    let seconds = since.elapsed().map(|e| e.as_secs()).unwrap_or(0);
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m", seconds / 60)
    } else {
        format!("{}h {}m", seconds / 3600, (seconds / 60) % 60)
    }
}

/// 相对活动时间（对齐 t3code `RelativeTimeLabel`：分钟级 "5m ago" / "now"）。
/// 解析 server 下发的 RFC3339（`YYYY-MM-DDTHH:MM:SSZ` 或带小数）。
pub fn format_relative_time(updated_at: Option<&str>) -> String {
    let Some(updated_at) = updated_at else { return "now".to_owned() };
    // 兼容两种 server 时间：RFC3339（updated_at）与 unix 秒（status_started_at）。
    let secs = updated_at
        .parse::<u64>()
        .ok()
        .or_else(|| parse_unix_seconds(updated_at))
        .unwrap_or(0);
    let now = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let elapsed = now.saturating_sub(secs);
    if elapsed < 60 { "now".to_owned() }
    else if elapsed < 3600 { format!("{}m ago", elapsed / 60) }
    else if elapsed < 86400 { format!("{}h ago", elapsed / 3600) }
    else { format!("{}d ago", elapsed / 86400) }
}

/// 极简 RFC3339 → unix 秒（server 只发 UTC `Z` 结尾）。
fn parse_unix_seconds(text: &str) -> Option<u64> {
    let text = text.strip_suffix('Z')?;
    let date = text.get(0..10)?;
    let time = text.get(11..19)?;
    let year: i64 = date.get(0..4)?.parse().ok()?;
    let month: u32 = date.get(5..7)?.parse().ok()?;
    let day: u32 = date.get(8..10)?.parse().ok()?;
    let hour: u64 = time.get(0..2)?.parse().ok()?;
    let minute: u64 = time.get(3..5)?.parse().ok()?;
    let second: u64 = time.get(6..8)?.parse().ok()?;
    let days = days_from_civil(year, month, day);
    Some((days as u64) * 86400 + hour * 3600 + minute * 60 + second)
}

/// Howard Hinnant 的 civil date → days since 1970-01-01。
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = year - if month <= 2 { 1 } else { 0 };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let doy = (153 * (month as i64 + if month > 2 { -3 } else { 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn connection_status_folds_into_top_status() {
        // t3code：连接中/断开折叠进 top status 节点，已连不显示标记。
        assert_eq!(ThreadStatus::Connecting.label(), "Connecting");
        assert_eq!(ThreadStatus::Offline.label(), "Offline");
        assert_eq!(ThreadStatus::Ready.label(), "");
        assert_eq!(ThreadStatus::Connecting.icon(), Some(aa_icons::IconName::Unplug));
        assert_eq!(ThreadStatus::Offline.icon(), Some(aa_icons::IconName::Unplug));
    }

    #[test]
    fn ready_does_not_show_working_duration() {
        // t3code：只有 preparing/working/waiting 显示 WorkingDuration，
        // ready 只显示相对时间。
        assert!(!ThreadStatus::Ready.shows_duration());
        assert!(ThreadStatus::Working.shows_duration());
        assert!(ThreadStatus::Waiting.shows_duration());
        assert!(ThreadStatus::Preparing.shows_duration());
        assert!(!ThreadStatus::Connecting.shows_duration());
    }

    #[test]
    fn sidebar_status_uses_activity_run_status_then_falls_back() {
        let mut meta = acp_types::ThreadShell {
            thread_id: "s1".into(),
            project_id: "p".into(),
            session_id: None,
            agent_id: "fake".into(),
            model_selection: None,
            cwd: "/tmp".into(),
            title: None,
            updated_at: None,
            status: acp_types::ThreadStatus::Ready,
            status_started_at: None,
            pending_request: None,
            archived: false,
            activity_run_status: None,
            parent: None,
        };
        // 无活动 run：回退到 status（t3code `activityRunStatus ?? status`）。
        assert_eq!(sidebar_status(&meta), ThreadStatus::Ready);
        // 有活动 run：优先用它，即使 latest status 是 Ready。
        meta.activity_run_status = Some(acp_types::ActivityRunStatus::Preparing);
        assert_eq!(sidebar_status(&meta), ThreadStatus::Preparing);
        meta.activity_run_status = Some(acp_types::ActivityRunStatus::Running);
        assert_eq!(sidebar_status(&meta), ThreadStatus::Working);
        // pending 仍优先于活动状态。
        meta.pending_request = Some(acp_types::PendingRequestSummary {
            id: "s1:approval".into(),
            kind: "approval".into(),
            blocking: true,
            created_at: "0".into(),
        });
        assert_eq!(sidebar_status(&meta), ThreadStatus::Approval);
    }

    #[test]
    fn status_labels_follow_t3code() {
        assert_eq!(ThreadStatus::Approval.label(), "Approval");
        assert_eq!(ThreadStatus::Input.label(), "Input");
        assert_eq!(ThreadStatus::Working.label(), "Working");
        assert_eq!(ThreadStatus::Waiting.label(), "Waiting");
        assert_eq!(ThreadStatus::Ready.label(), "");
    }

    #[test]
    fn known_agents_get_brand_icons_others_use_initials() {
        assert!(agent_icon("zed").is_some());
        assert!(agent_icon("opencode").is_some());
        assert_eq!(agent_icon("claude-acp"), Some(aa_icons::IconName::AiClaude));
        assert_eq!(agent_icon("gemini"), Some(aa_icons::IconName::AiGemini));
        assert_eq!(agent_icon("antigravity-acp"), Some(aa_icons::IconName::AiGoogle));
        // 自定义 agent 不按名字/命令猜品牌。
        assert!(agent_icon("work-codex").is_none());
        assert!(agent_icon("custom-agent").is_none());
        // 模型按钮用通用 glyph 兜底（t3code ProviderIcon fallback），必须已内嵌。
        assert_eq!(
            agent_button_icon("custom-agent"),
            aa_icons::IconName::AcpRegistry
        );
        assert!(!agent_button_icon("custom-agent").svg_bytes().is_empty());
        assert_eq!(agent_initials("Codex (hub)"), "CH");
        assert_eq!(agent_initials("work_codex"), "WC");
    }

    #[test]
    fn descriptor_icon_only_brands_registry_agents() {
        // 用户自定义 ACP：标识恰好叫 claude 也不认品牌。
        let custom = acp_types::AgentProvider::custom("my-claude");
        assert_eq!(
            agent_descriptor_icon(&custom),
            aa_icons::IconName::AcpRegistry
        );

        let mut registry = acp_types::AgentProvider::custom("claude-acp");
        registry.source = acp_types::AgentSource::Registry;
        assert_eq!(
            agent_descriptor_icon(&registry),
            aa_icons::IconName::AiClaude
        );

        registry.agent_id = "unknown-agent".into();
        assert_eq!(
            agent_descriptor_icon(&registry),
            aa_icons::IconName::AcpRegistry
        );
    }

    #[test]
    fn sidebar_status_pending_overrides_run_status() {
        let mut meta = acp_types::ThreadShell {
            thread_id: "s1".into(),
            project_id: "p".into(),
            session_id: None,
            agent_id: "fake".into(),
            model_selection: None,
            cwd: "/tmp".into(),
            title: None,
            updated_at: None,
            status: acp_types::ThreadStatus::Working,
            status_started_at: None,
            activity_run_status: None,
            pending_request: None,
            archived: false,
            parent: None,
        };
        // run 在跑且无 pending → Working
        assert_eq!(sidebar_status(&meta), ThreadStatus::Working);
        // run 继续跑，同时弹 approval → 侧边栏显示 Approval，但底层 status 仍是 Working
        meta.pending_request = Some(acp_types::PendingRequestSummary {
            id: "s1:approval".into(),
            kind: "approval".into(),
            blocking: true,
            created_at: "0".into(),
        });
        assert_eq!(sidebar_status(&meta), ThreadStatus::Approval);
        assert_eq!(meta.status, acp_types::ThreadStatus::Working);
    }

    #[test]
    fn duration_is_compact() {
        let now = SystemTime::now();
        assert_eq!(format_duration_since(now), "0s");
        assert_eq!(
            format_duration_since(now - std::time::Duration::from_secs(125)),
            "2m"
        );
        assert_eq!(
            format_duration_since(now - std::time::Duration::from_secs(5400)),
            "1h 30m"
        );
    }
}
