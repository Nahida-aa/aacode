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
            Self::Ready => "",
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
            Self::Ready => "",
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
        matches!(
            self,
            Self::Preparing | Self::Working | Self::Waiting | Self::Ready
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

/// ACP agent 名 / registry id / 启动命令 → 品牌图标。
///
/// 先精确匹配稳定 id（registry 的 `claude-acp`、本地命令 `claude` 等），
/// 再按包含关系匹配用户自定义名（`work-codex`）；都没有品牌时返回 `None`，
/// 由调用方决定走 initials 还是通用 ACP glyph。
pub fn agent_icon(name: &str) -> Option<aa_icons::IconName> {
    use aa_icons::IconName;

    let name = name.to_ascii_lowercase();
    let exact = match name.as_str() {
        "zed" => Some(IconName::AiZed),
        "opencode" | "open-code" | "opencode-v2" => Some(IconName::AiOpenCode),
        "claude" | "claude-code" | "claude-acp" | "anthropic" => Some(IconName::AiClaude),
        "codex" | "codex-acp" | "openai" | "gpt" | "chatgpt" => Some(IconName::AiOpenAi),
        "gemini" | "gemini-cli" => Some(IconName::AiGemini),
        "google" | "antigravity-acp" => Some(IconName::AiGoogle),
        "copilot" | "github-copilot" | "github-copilot-cli" => Some(IconName::Copilot),
        "mistral" | "mistral-vibe" => Some(IconName::AiMistral),
        "deepseek" | "deep-seek" => Some(IconName::AiDeepSeek),
        "ollama" => Some(IconName::AiOllama),
        "lmstudio" | "lm-studio" => Some(IconName::AiLmStudio),
        "llama.cpp" | "llama-cpp" | "llamacpp" => Some(IconName::AiLlamaCpp),
        "openrouter" | "open-router" => Some(IconName::AiOpenRouter),
        "vercel" | "v0" => Some(IconName::AiVercel),
        "grok" | "xai" | "x-ai" | "grok-build" => Some(IconName::AiXAi),
        "bedrock" | "aws-bedrock" => Some(IconName::AiBedrock),
        "openai-compatible" | "openai_compat" => Some(IconName::AiOpenAiCompat),
        "anthropic-compatible" | "anthropic_compat" => Some(IconName::AiAnthropicCompat),
        _ => None,
    };
    exact.or_else(|| {
        // 用户自定义名/命令里带品牌词时也能匹配（如 "work-codex"）。
        const BRANDS: &[(&str, IconName)] = &[
            ("claude", IconName::AiClaude),
            ("codex", IconName::AiOpenAi),
            ("opencode", IconName::AiOpenCode),
            ("gemini", IconName::AiGemini),
            ("google", IconName::AiGoogle),
            ("copilot", IconName::Copilot),
            ("anthropic", IconName::AiAnthropic),
            ("openai", IconName::AiOpenAi),
            ("mistral", IconName::AiMistral),
            ("deepseek", IconName::AiDeepSeek),
            ("ollama", IconName::AiOllama),
            ("lmstudio", IconName::AiLmStudio),
            ("llama", IconName::AiLlamaCpp),
            ("openrouter", IconName::AiOpenRouter),
            ("grok", IconName::AiXAi),
            ("bedrock", IconName::AiBedrock),
            ("vercel", IconName::AiVercel),
        ];
        BRANDS
            .iter()
            .find(|(token, _)| name.contains(token))
            .map(|(_, icon)| *icon)
    })
}

/// `AgentDescriptor` → 设置列表/线程行用的品牌图标；无品牌时回退通用 ACP glyph。
///
/// 依次看 registry id、实例名、启动命令、展示名：registry agent 的 id 最可靠，
/// 本地 agent 则通常能从命令（`claude` / `gemini` …）认出来。
pub fn agent_descriptor_icon(agent: &acp_types::AgentDescriptor) -> aa_icons::IconName {
    [
        Some(agent.agent_id.as_str()),
        Some(agent.name.as_str()),
        Some(agent.command.as_str()),
        agent.label.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter(|value| !value.is_empty())
    .find_map(agent_icon)
    .unwrap_or(aa_icons::IconName::AcpRegistry)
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
        assert_eq!(ThreadStatus::Ready.label(), "");
    }

    #[test]
    fn known_agents_get_brand_icons_others_use_initials() {
        assert!(agent_icon("zed").is_some());
        assert!(agent_icon("opencode").is_some());
        assert_eq!(agent_icon("claude-acp"), Some(aa_icons::IconName::AiClaude));
        assert_eq!(agent_icon("gemini"), Some(aa_icons::IconName::AiGemini));
        assert_eq!(agent_icon("work-codex"), Some(aa_icons::IconName::AiOpenAi));
        assert_eq!(
            agent_icon("google-antigravity"),
            Some(aa_icons::IconName::AiGoogle)
        );
        assert!(agent_icon("custom-agent").is_none());
        // 模型按钮用通用 glyph 兜底（t3code ProviderIcon fallback），必须已内嵌。
        assert_eq!(
            agent_button_icon("custom-agent"),
            aa_icons::IconName::AcpRegistry
        );
        assert!(agent_button_icon("custom-agent").svg_bytes().is_some());
        assert_eq!(agent_initials("Codex (hub)"), "CH");
        assert_eq!(agent_initials("work_codex"), "WC");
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
