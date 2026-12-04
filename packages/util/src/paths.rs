//! aacode 的本地路径约定：数据根目录与用户设置文件。
//!
//! 只做定位，不读内容；读写见 [`crate::jsonc`] 与 [`crate::fs`]。

use std::path::PathBuf;

/// aacode 的数据根目录：`$AACODE_HOME`，否则 `{config_dir}/aacode`。
///
/// server 与桌面端都从这里派生 settings / environment_id / 引导文件 / 连接目录。
/// dev 通过 `AACODE_HOME` 指向独立目录（例如 worktree 下的 `.aacode-dev`），
/// 和正式数据彻底分开；同一个 home 只允许一个 server（见 server 的归属锁）。
pub fn home() -> PathBuf {
    if let Some(path) = std::env::var_os("AACODE_HOME") {
        return PathBuf::from(path);
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("aacode")
}

/// 用户设置文件：`$AACODE_SETTINGS`，否则 `{home}/settings.jsonc`。
///
/// 读哪个文件是应用自己的约定（同机 server 与桌面端必须看到同一份）。
pub fn settings_path() -> PathBuf {
    if let Some(path) = std::env::var_os("AACODE_SETTINGS") {
        return PathBuf::from(path);
    }
    home().join("settings.jsonc")
}

/// 客户端本地设置文件：`{home}/client-settings.json`。
///
/// 与 server 的 `settings.jsonc` 分开：这里只放本端偏好（主题、布局、编辑器），
/// 按 t3code 的 `stateDir/client-settings.json` 约定，不放任何 server 权威字段。
pub fn client_settings_path() -> PathBuf {
    home().join("client-settings.json")
}

#[cfg(test)]
mod tests {
    use super::settings_path;

    #[test]
    fn settings_path_is_overridable() {
        // 只验证形状：不设 AACODE_SETTINGS 时以 settings.jsonc 结尾。
        if std::env::var_os("AACODE_SETTINGS").is_none() {
            assert!(settings_path().ends_with("aacode/settings.jsonc"));
        }
    }
}
