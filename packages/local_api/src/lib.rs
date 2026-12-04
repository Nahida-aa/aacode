//! 本机能力注入层（对齐 t3code `LocalApi`，见 t3code
//! `packages/contracts/src/ipc.ts` 的 `LocalApi` 契约）。
//!
//! `trait LocalApi` 定义统一契约。真实实现按平台用 `cfg` 编译期选定
//! （`NativeLocalApi` / `WebLocalApi`），调用方泛型注入。
//!
//! 保留 trait 不是为了运行时分流，而是**副作用隔离**：本机能力（文件/网络/
//! 系统弹窗）是副作用，测试要能替换成 [`FakeLocalApi`]。这与项目里
//! `Credentials` + `FakeCredentials`、`Connector` + `FakeConnector` 同一范式。
//!
//! - native：文件存储 + `rfd` 文件夹选择 + 平台外链
//! - wasm：localStorage（同步 API 包成"假 future"，与 t3code 浏览器路径一致）
//!   + `window.open` 兜底

use std::future::Future;

/// 客户端本地设置（只放本端偏好，不放任何 server 权威字段）。
///
/// 对齐 t3code `ClientSettings` 的语义：主题、标题栏、编辑器布局——
/// 纯渲染/交互偏好，跨环境共享，存本地（native 文件 / wasm localStorage）。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClientSettings {
    #[serde(default)]
    pub theme: ThemeSettings,
    #[serde(default)]
    pub title_bar: TitleBarSettings,
    #[serde(default)]
    pub agent: AgentSettings,
    /// 出站 HTTP/HTTPS 代理（对齐 Zed 顶层 `proxy`）：空串 = 跟随环境变量。
    /// 归 client：每个客户端的网络环境不同；ACP agent 自己发请求时由它读取。
    #[serde(default)]
    pub proxy: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ThemeSettings {
    #[serde(default = "default_theme_selection")]
    pub selection: String,
    #[serde(default = "default_theme_name")]
    pub name: String,
    #[serde(default = "default_light_theme")]
    pub light: String,
    #[serde(default = "default_dark_theme")]
    pub dark: String,
    #[serde(default = "default_theme_mode")]
    pub mode: String,
}

fn default_theme_selection() -> String { "dynamic".to_owned() }
fn default_theme_name() -> String { "".to_owned() }
fn default_light_theme() -> String { "light".to_owned() }
fn default_dark_theme() -> String { "dark".to_owned() }
fn default_theme_mode() -> String { "system".to_owned() }

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TitleBarSettings {
    #[serde(default = "default_button_layout")]
    pub button_layout: String,
}

fn default_button_layout() -> String { "platform_default".to_owned() }

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AgentSettings {
    #[serde(default = "default_message_editor_min_lines")]
    pub message_editor_min_lines: usize,
    #[serde(default)]
    pub max_content_width: Option<usize>,
}

fn default_message_editor_min_lines() -> usize { 4 }

/// 本机能力错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LocalApiError {
    #[error("本机能力不可用：{0}")]
    Unavailable(String),
    #[error("存储失败：{0}")]
    Storage(String),
    #[error("用户取消")]
    Cancelled,
}

/// 统一异步契约。真实实现条件编译选定，测试用 [`FakeLocalApi`] 替换。
pub trait LocalApi: Clone {
    /// 选择文件夹；用户取消返回 `None`。
    fn pick_folder(&self) -> impl Future<Output = Result<Option<String>, LocalApiError>>;
    /// 确认弹窗。
    fn confirm(
        &self,
        message: &str,
        destructive: bool,
    ) -> impl Future<Output = Result<bool, LocalApiError>>;
    /// 打开外部链接。
    fn open_external(&self, url: &str) -> impl Future<Output = Result<(), LocalApiError>>;
    /// 打开系统设置。
    fn open_system_settings(&self, pane: &str)
        -> impl Future<Output = Result<(), LocalApiError>>;
    /// 读取 client settings；不存在返回 `None`。
    fn get_client_settings(&self) -> impl Future<Output = Result<Option<ClientSettings>, LocalApiError>>;
    /// 覆盖写入 client settings。
    fn set_client_settings(&self, settings: &ClientSettings) -> impl Future<Output = Result<(), LocalApiError>>;
}

#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub use native::NativeLocalApi;

#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(target_arch = "wasm32")]
pub use web::WebLocalApi;

/// 测试替身：纯内存、无副作用，可脚本化返回值与记录调用。
///
/// 与 `FakeConnector` 同范式：用 `Arc<Mutex<...>>` 记录观察到的调用，
/// 让测试断言"UI 是否请求了某个本机能力"，而不真的弹窗/写盘/开链接。
#[derive(Debug, Clone, Default)]
pub struct FakeLocalApi {
    state: std::sync::Arc<std::sync::Mutex<FakeState>>,
}

#[derive(Debug, Default)]
struct FakeState {
    client_settings: Option<ClientSettings>,
    pick_folder_result: Option<String>,
    confirm_result: Option<bool>,
    opened_external: Vec<String>,
    opened_system_settings: Vec<String>,
    errors: Vec<String>,
}

impl FakeLocalApi {
    pub fn new() -> Self {
        Self::default()
    }

    /// 脚本化：下次 pick_folder 返回该值（None = 用户取消）。
    pub fn set_pick_folder_result(&self, value: Option<String>) {
        self.state.lock().expect("fake 锁").pick_folder_result = value;
    }

    /// 脚本化：下次 confirm 返回该值。
    pub fn set_confirm_result(&self, value: bool) {
        self.state.lock().expect("fake 锁").confirm_result = Some(value);
    }

    /// 脚本化：下次 client settings 读写返回该错误（如模拟磁盘满）。
    pub fn set_error(&self, message: impl Into<String>) {
        self.state.lock().expect("fake 锁").errors.push(message.into());
    }

    pub fn opened_external(&self) -> Vec<String> {
        self.state.lock().expect("fake 锁").opened_external.clone()
    }

    pub fn opened_system_settings(&self) -> Vec<String> {
        self.state.lock().expect("fake 锁").opened_system_settings.clone()
    }
}

impl LocalApi for FakeLocalApi {
    async fn pick_folder(&self) -> Result<Option<String>, LocalApiError> {
        let mut state = self.state.lock().expect("fake 锁");
        if !state.errors.is_empty() {
            return Err(LocalApiError::Unavailable(state.errors.remove(0)));
        }
        Ok(state.pick_folder_result.take())
    }

    async fn confirm(&self, _message: &str, _destructive: bool) -> Result<bool, LocalApiError> {
        let mut state = self.state.lock().expect("fake 锁");
        if !state.errors.is_empty() {
            return Err(LocalApiError::Unavailable(state.errors.remove(0)));
        }
        Ok(state.confirm_result.unwrap_or(false))
    }

    async fn open_external(&self, url: &str) -> Result<(), LocalApiError> {
        let mut state = self.state.lock().expect("fake 锁");
        if !state.errors.is_empty() {
            return Err(LocalApiError::Unavailable(state.errors.remove(0)));
        }
        state.opened_external.push(url.to_owned());
        Ok(())
    }

    async fn open_system_settings(&self, pane: &str) -> Result<(), LocalApiError> {
        let mut state = self.state.lock().expect("fake 锁");
        state.opened_system_settings.push(pane.to_owned());
        Ok(())
    }

    async fn get_client_settings(&self) -> Result<Option<ClientSettings>, LocalApiError> {
        let mut state = self.state.lock().expect("fake 锁");
        if !state.errors.is_empty() {
            return Err(LocalApiError::Storage(state.errors.remove(0)));
        }
        Ok(state.client_settings.clone())
    }

    async fn set_client_settings(&self, settings: &ClientSettings) -> Result<(), LocalApiError> {
        let mut state = self.state.lock().expect("fake 锁");
        if !state.errors.is_empty() {
            return Err(LocalApiError::Storage(state.errors.remove(0)));
        }
        state.client_settings = Some(settings.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fake_records_and_scripts() {
        let api = FakeLocalApi::new();
        assert!(api.get_client_settings().await.unwrap().is_none());

        api.set_client_settings(&ClientSettings { theme: ThemeSettings { mode: "dark".to_owned(), ..Default::default() }, ..Default::default() }).await.unwrap();
        assert_eq!(
            api.get_client_settings().await.unwrap().map(|s| s.theme.mode),
            Some("dark".to_owned())
        );

        api.set_pick_folder_result(Some("/projects/app".to_owned()));
        assert_eq!(
            api.pick_folder().await.unwrap().as_deref(),
            Some("/projects/app")
        );
        // 一次性脚本消费后回到默认（取消）。
        assert!(api.pick_folder().await.unwrap().is_none());

        api.open_external("https://example.com").await.unwrap();
        assert_eq!(api.opened_external(), ["https://example.com"]);

        api.set_confirm_result(true);
        assert!(api.confirm("删除?", true).await.unwrap());

        api.set_error("disk full");
        assert!(matches!(
            api.set_client_settings(&ClientSettings::default()).await,
            Err(LocalApiError::Storage(_))
        ));
    }
}
