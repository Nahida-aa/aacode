//! wasm（浏览器）本机能力实现：localStorage + window.open。
//!
//! client settings 走固定 key `aacode:client-settings:v1` 的同步 localStorage，
//! 包成"立即 ready 的 future"（与 t3code 浏览器路径一致——它的
//! `getClientSettings: async () => readBrowserClientSettings()` 同样是假 future）。
//! 浏览器里没有原生文件夹选择/系统设置，相关能力返回 Unavailable。

use web_sys::Storage;

use super::{ClientSettings, LocalApi, LocalApiError};

const CLIENT_SETTINGS_KEY: &str = "aacode:client-settings:v1";

#[derive(Debug, Clone)]
pub struct WebLocalApi;

impl WebLocalApi {
    pub fn new() -> Self {
        Self
    }

    fn storage() -> Result<Storage, LocalApiError> {
        web_sys::window()
            .ok_or_else(|| LocalApiError::Unavailable("没有 window".to_owned()))?
            .local_storage()
            .map_err(|error| LocalApiError::Storage(format!("{error:?}")))?
            .ok_or_else(|| LocalApiError::Unavailable("localStorage 不可用".to_owned()))
    }
}

impl Default for WebLocalApi {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalApi for WebLocalApi {
    async fn pick_folder(&self) -> Result<Option<String>, LocalApiError> {
        // 浏览器无原生文件夹选择（File System Access API 未接入）。
        Err(LocalApiError::Unavailable(
            "浏览器不支持文件夹选择".to_owned(),
        ))
    }

    async fn confirm(&self, message: &str, _destructive: bool) -> Result<bool, LocalApiError> {
        let _ = message;
        Ok(false)
    }

    async fn open_external(&self, url: &str) -> Result<(), LocalApiError> {
        let window = web_sys::window()
            .ok_or_else(|| LocalApiError::Unavailable("没有 window".to_owned()))?;
        window
            .open_with_url_and_target(url, "_blank")
            .map_err(|error| LocalApiError::Unavailable(format!("{error:?}")))?;
        Ok(())
    }

    async fn open_system_settings(&self, pane: &str) -> Result<(), LocalApiError> {
        let _ = pane;
        Err(LocalApiError::Unavailable(
            "浏览器不支持系统设置".to_owned(),
        ))
    }

    async fn get_client_settings(&self) -> Result<Option<ClientSettings>, LocalApiError> {
        // 同步 localStorage 包成假 future——与 t3code 浏览器路径一致。
        let text = Self::storage()?.get_item(CLIENT_SETTINGS_KEY).map_err(|error| LocalApiError::Storage(format!("{error:?}")))?;
        match text {
            Some(text) => // schema 由 ClientSettings 类型表达（对齐 t3code getLocalStorageItem<T, Schema>）
        serde_json::from_str(&text).map(Some).map_err(|error| LocalApiError::Storage(error.to_string())),
            None => Ok(None),
        }
    }

    async fn set_client_settings(&self, settings: &ClientSettings) -> Result<(), LocalApiError> {
        let value = serde_json::to_string(settings)
            .map_err(|error| LocalApiError::Storage(error.to_string()))?;
        Self::storage().and_then(|storage| {
            storage
                .set_item(CLIENT_SETTINGS_KEY, &value)
                .map_err(|error| LocalApiError::Storage(format!("{error:?}")))
        })
    }
}
