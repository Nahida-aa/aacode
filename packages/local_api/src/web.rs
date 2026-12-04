//! wasm（浏览器）本机能力实现：localStorage + window.open。
//!
//! client settings 走固定 key `aacode:client-settings:v1` 的同步 localStorage，
//! 包成"立即 ready 的 future"（与 t3code 浏览器路径一致——它的
//! `getClientSettings: async () => readBrowserClientSettings()` 同样是假 future）。
//! 浏览器里没有原生文件夹选择/系统设置，相关能力返回 Unavailable。

use std::future::Future;

use web_sys::Storage;

use super::LocalApiError;

const CLIENT_SETTINGS_KEY: &str = "aacode:client-settings:v1";

#[derive(Debug, Clone)]
pub struct LocalApi;

impl LocalApi {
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

impl Default for LocalApi {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalApi {
    pub fn pick_folder(&self) -> impl Future<Output = Result<Option<String>, LocalApiError>> {
        // 浏览器无原生文件夹选择（File System Access API 未接入）。
        async { Err(LocalApiError::Unavailable("浏览器不支持文件夹选择".to_owned())) }
    }

    pub fn confirm(
        &self,
        message: &str,
        _destructive: bool,
    ) -> impl Future<Output = Result<bool, LocalApiError>> {
        let _ = message;
        async { Ok(false) }
    }

    pub fn open_external(&self, url: &str) -> impl Future<Output = Result<(), LocalApiError>> {
        let url = url.to_owned();
        async move {
            let window = web_sys::window()
                .ok_or_else(|| LocalApiError::Unavailable("没有 window".to_owned()))?;
            window
                .open_with_url_and_target(&url, "_blank")
                .map_err(|error| LocalApiError::Unavailable(format!("{error:?}")))?;
            Ok(())
        }
    }

    pub fn open_system_settings(
        &self,
        pane: &str,
    ) -> impl Future<Output = Result<(), LocalApiError>> {
        let _ = pane;
        async {
            Err(LocalApiError::Unavailable(
                "浏览器不支持系统设置".to_owned(),
            ))
        }
    }

    pub fn load_client_settings(&self) -> impl Future<Output = Result<Option<String>, LocalApiError>> {
        // 同步 localStorage 包成假 future——与 t3code 浏览器路径一致。
        let result = Self::storage().map(|storage| storage.get_item(CLIENT_SETTINGS_KEY).ok().flatten());
        async move { result }
    }

    pub fn save_client_settings(&self, value: &str) -> impl Future<Output = Result<(), LocalApiError>> {
        let result = Self::storage().and_then(|storage| {
            storage
                .set_item(CLIENT_SETTINGS_KEY, value)
                .map_err(|error| LocalApiError::Storage(format!("{error:?}")))
        });
        async move { result }
    }
}
