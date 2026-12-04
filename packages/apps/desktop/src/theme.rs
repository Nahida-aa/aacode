//! 主题派生：纯函数，从持久化的 `ClientSettings.theme` 算出 iced 调色板。
//!
//! 对齐 iced 官方主题化模式（gallery 示例的 `theme(&self) -> Theme`）：
//! state 只存用户选了什么，渲染用的 Theme 是纯派生，不另存一份副本。
//! `system_mode` 是运行时状态（系统明暗），不持久化，单独作为参数传入。

use aa_theme_iced::Theme as AppTheme;

/// 主题名 → 调色板。aa_theme_iced 只有 Catppuccin 深浅两套。
fn palette_for(name: &str) -> AppTheme {
    let name = name.to_lowercase();
    if name.contains("latte") || name.contains("light") {
        AppTheme::light()
    } else {
        AppTheme::dark()
    }
}

/// 从持久化主题配置 + 运行时系统明暗派生调色板（iced `theme()` 回调的等价物）。
pub fn palette(
    settings: &aacode_local_api::ThemeSettings,
    system_mode: iced::theme::Mode,
) -> AppTheme {
    if settings.selection == "static" {
        palette_for(&settings.name)
    } else {
        match settings.mode.as_str() {
            "light" => palette_for(&settings.light),
            "dark" => palette_for(&settings.dark),
            _ => match system_mode {
                iced::theme::Mode::Light => palette_for(&settings.light),
                _ => palette_for(&settings.dark),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(selection: &str, name: &str, mode: &str) -> aacode_local_api::ThemeSettings {
        aacode_local_api::ThemeSettings {
            selection: selection.into(),
            name: name.into(),
            light: "Catppuccin Latte".into(),
            dark: "Catppuccin Macchiato".into(),
            mode: mode.into(),
        }
    }

    #[test]
    fn static_selection_uses_theme_name() {
        let light = settings("static", "Catppuccin Latte", "dark");
        assert_eq!(palette(&light, iced::theme::Mode::Dark), AppTheme::light());
        let dark = settings("static", "Catppuccin Macchiato", "light");
        assert_eq!(palette(&dark, iced::theme::Mode::Light), AppTheme::dark());
    }

    #[test]
    fn dynamic_selection_uses_light_and_dark_names() {
        // 与 Zed 一致：dynamic 下 light/dark 各自是独立主题名，而不是固定色板。
        let mut s = settings("dynamic", "x", "light");
        s.light = "Catppuccin Macchiato".into();
        assert_eq!(palette(&s, iced::theme::Mode::Dark), AppTheme::dark());
        s.mode = "dark".into();
        s.dark = "Catppuccin Latte".into();
        assert_eq!(palette(&s, iced::theme::Mode::Light), AppTheme::light());
    }

    #[test]
    fn dynamic_selection_follows_mode_and_system() {
        assert_eq!(
            palette(&settings("dynamic", "x", "light"), iced::theme::Mode::Dark),
            AppTheme::light()
        );
        assert_eq!(
            palette(&settings("dynamic", "x", "dark"), iced::theme::Mode::Light),
            AppTheme::dark()
        );

        let system = settings("dynamic", "x", "system");
        assert_eq!(
            palette(&system, iced::theme::Mode::Light),
            AppTheme::light()
        );
        assert_eq!(palette(&system, iced::theme::Mode::Dark), AppTheme::dark());
    }
}
