//! native（desktop）本机能力实现：文件存储 + `rfd` 文件夹选择 + 平台外链。
//!
//! client settings 落 `{aacode_home}/client-settings.json`，与 server 的
//! `settings.jsonc` 分开（谁拥有谁写，避免双写漂移）。

use std::path::PathBuf;

use super::{ClientSettings, LocalApi, LocalApiError};

#[derive(Debug, Clone)]
pub struct NativeLocalApi;

impl NativeLocalApi {
    pub fn new() -> Self {
        Self
    }
}

impl Default for NativeLocalApi {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalApi for NativeLocalApi {
    async fn pick_folder(&self) -> Result<Option<String>, LocalApiError> {
        let picked = rfd::AsyncFileDialog::new()
            .pick_folder()
            .await
            .ok_or(LocalApiError::Cancelled)?;
        Ok(Some(picked.path().to_string_lossy().into_owned()))
    }

    async fn confirm(&self, message: &str, _destructive: bool) -> Result<bool, LocalApiError> {
        // native 的确认弹窗由 iced overlay 承担（见 apps/desktop），这里没有
        // 独立于 UI 的原生 dialog；返回 false 表示"调用方需自行弹 UI 确认"。
        let _ = message;
        Ok(false)
    }

    async fn open_external(&self, url: &str) -> Result<(), LocalApiError> {
        open_with_platform(url).map_err(|error| LocalApiError::Unavailable(error.to_string()))
    }

    async fn open_system_settings(&self, pane: &str) -> Result<(), LocalApiError> {
        let _ = pane;
        Err(LocalApiError::Unavailable(
            "native 系统设置入口尚未接入".to_owned(),
        ))
    }

    async fn get_client_settings(&self) -> Result<Option<ClientSettings>, LocalApiError> {
        let path = Self::path();
        let text = match tokio::fs::read_to_string(&path).await {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(LocalApiError::Storage(error.to_string())),
        };
        // schema 由 ClientSettings 类型表达（对齐 t3code getLocalStorageItem<T, Schema>）
        serde_json::from_str(&text).map(Some).map_err(|error| LocalApiError::Storage(error.to_string()))
    }

    async fn set_client_settings(&self, settings: &ClientSettings) -> Result<(), LocalApiError> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|error| LocalApiError::Storage(error.to_string()))?;
        }
        // 原子写：临时文件 + rename，避免中途崩溃留下半份设置。
        let temp = path.with_extension("json.tmp");
        let value = serde_json::to_string_pretty(settings)
            .map_err(|error| LocalApiError::Storage(error.to_string()))?;
        tokio::fs::write(&temp, value)
            .await
            .map_err(|error| LocalApiError::Storage(error.to_string()))?;
        tokio::fs::rename(&temp, &path)
            .await
            .map_err(|error| LocalApiError::Storage(error.to_string()))
    }
}

impl NativeLocalApi {
    fn path() -> PathBuf {
        aacode_util::paths::client_settings_path()
    }
}

#[cfg(target_os = "linux")]
fn open_with_platform(url: &str) -> std::io::Result<()> {
    std::process::Command::new("xdg-open").arg(url).spawn()?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn open_with_platform(url: &str) -> std::io::Result<()> {
    std::process::Command::new("open").arg(url).spawn()?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn open_with_platform(url: &str) -> std::io::Result<()> {
    std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn()?;
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn open_with_platform(_url: &str) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "本机打开外链不支持该平台",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn client_settings_round_trip() {
        let api = NativeLocalApi::new();
        // 用独立 AACODE_HOME 隔离测试，避免碰用户真实设置。
        let dir = std::env::temp_dir().join(format!("aacode-local-api-test-{}", std::process::id()));
        unsafe { std::env::set_var("AACODE_HOME", &dir); }

        assert!(api.get_client_settings().await.unwrap().is_none());

        let settings = super::super::ClientSettings {
            theme: super::super::ThemeSettings {
                mode: "dark".to_owned(),
                ..Default::default()
            },
            ..Default::default()
        };
        api.set_client_settings(&settings).await.unwrap();
        assert_eq!(
            api.get_client_settings().await.unwrap().map(|s| s.theme.mode),
            Some("dark".to_owned())
        );
        assert!(!dir.join("client-settings.json.tmp").exists());

        // 路径是目录时读会失败（Is a directory），不能当成 NotFound。
        std::fs::remove_file(dir.join("client-settings.json")).unwrap();
        std::fs::create_dir(dir.join("client-settings.json")).unwrap();
        let result = api.get_client_settings().await;
        assert!(matches!(result, Err(LocalApiError::Storage(_))), "实际 {result:?}");

        std::fs::remove_dir_all(&dir).ok();
        unsafe { std::env::remove_var("AACODE_HOME"); }
    }
}
