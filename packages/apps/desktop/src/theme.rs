//! 主题设置与主题实例的唯一来源。
//!
//! 设置窗口只读这里的字段、只发消息；`App.theme` 是渲染用的调色板，由
//! [`ThemeSettings::palette`] 一处算出。以前主题字段在 `App` 和 `SettingsUi`
//! 各存一份，每个 match 分支手动同步，容易漏。

use iced::widget::Widget;
use aa_theme_iced::Theme as AppTheme;

/// 主题应用状态（持久化字段 + 运行时系统明暗）。
#[derive(Debug, Clone)]
pub struct ThemeSettings {
    /// static（单一主题名）/ dynamic（按明暗切换）。
    pub selection: String,
    /// static 时的主题名。
    pub name: String,
    /// dynamic 时浅色用的主题名。
    pub light: String,
    /// dynamic 时深色用的主题名。
    pub dark: String,
    /// light / dark / system。
    pub mode: String,
    /// 系统当前明暗（mode = system 时用）。
    pub system_mode: iced::theme::Mode,
}

impl ThemeSettings {
    pub fn from_settings(settings: aacode_settings::ThemeSettings) -> Self {
        Self {
            selection: settings.selection,
            name: settings.name,
            light: settings.light,
            dark: settings.dark,
            mode: settings.mode,
            system_mode: iced::theme::Mode::Dark,
        }
    }

    /// 主题名 → 调色板。aa_theme_iced 只有 Catppuccin 深浅两套。
    fn palette_for(name: &str) -> AppTheme {
        let name = name.to_lowercase();
        if name.contains("latte") || name.contains("light") {
            AppTheme::light()
        } else {
            AppTheme::dark()
        }
    }

    pub fn palette(&self) -> AppTheme {
        if self.selection == "static" {
            Self::palette_for(&self.name)
        } else {
            match self.mode.as_str() {
                "light" => Self::palette_for(&self.light),
                "dark" => Self::palette_for(&self.dark),
                _ => match self.system_mode {
                    iced::theme::Mode::Light => Self::palette_for(&self.light),
                    _ => Self::palette_for(&self.dark),
                },
            }
        }
    }

    pub fn set_system_mode(&mut self, mode: iced::theme::Mode) {
        self.system_mode = mode;
    }

    pub fn set_selection(&mut self, value: String) {
        self.selection = value;
    }

    pub fn set_name(&mut self, value: String) {
        self.name = value;
    }

    pub fn set_light(&mut self, value: String) {
        self.light = value;
    }

    pub fn set_dark(&mut self, value: String) {
        self.dark = value;
    }

    pub fn set_mode(&mut self, value: String) {
        self.mode = value;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(selection: &str, name: &str, mode: &str) -> ThemeSettings {
        ThemeSettings {
            selection: selection.into(),
            name: name.into(),
            light: "Catppuccin Latte".into(),
            dark: "Catppuccin Macchiato".into(),
            mode: mode.into(),
            system_mode: iced::theme::Mode::Dark,
        }
    }

    #[test]
    fn static_selection_uses_theme_name() {
        let light = settings("static", "Catppuccin Latte", "dark");
        assert_eq!(light.palette(), AppTheme::light());
        let dark = settings("static", "Catppuccin Macchiato", "light");
        assert_eq!(dark.palette(), AppTheme::dark());
    }

    #[test]
    fn dynamic_selection_uses_light_and_dark_names() {
        // 与 Zed 一致：dynamic 下 light/dark 各自是独立主题名，而不是固定色板。
        let mut settings = settings("dynamic", "x", "light");
        settings.set_light("Catppuccin Macchiato".into());
        assert_eq!(settings.palette(), AppTheme::dark());
        settings.set_mode("dark".into());
        settings.set_dark("Catppuccin Latte".into());
        assert_eq!(settings.palette(), AppTheme::light());
    }

    #[test]
    fn dynamic_selection_follows_mode_and_system() {
        assert_eq!(
            settings("dynamic", "x", "light").palette(),
            AppTheme::light()
        );
        assert_eq!(settings("dynamic", "x", "dark").palette(), AppTheme::dark());

        let mut system = settings("dynamic", "x", "system");
        system.set_system_mode(iced::theme::Mode::Light);
        assert_eq!(system.palette(), AppTheme::light());
        system.set_system_mode(iced::theme::Mode::Dark);
        assert_eq!(system.palette(), AppTheme::dark());
    }
}
