//! 配对链接的读取与剥离（需求 R3）。
//!
//! 约定：配对码只出现在 URL fragment（`#token=…`），**不放 query**；客户端读到后
//! 立刻用 `history.replaceState` 把它从地址栏抹掉，地址栏、历史记录、截图和
//! `document.referrer` 里都不留（t3code `packages/shared/src/remote.ts` 同款做法）。
//!
//! 同源托管（server 自己发页面）时 host 取 `location.host`；跨源托管时允许
//! fragment 里额外带 `host=`，这样页面不用去猜 server 地址。

use wasm_bindgen::JsValue;
use web_sys::UrlSearchParams;

/// fragment 里带来的配对请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingRequest {
    pub host: String,
    pub code: String,
}

/// 读走 fragment 里的配对请求并立即从地址栏剥离；没有就是 `None`。
pub fn take_request() -> Option<PairingRequest> {
    let window = web_sys::window()?;
    let location = window.location();
    let hash = location.hash().ok()?;
    let params = UrlSearchParams::new_with_str(hash.trim_start_matches('#')).ok()?;

    let code = params
        .get("token")
        .map(|code| code.trim().to_owned())
        .filter(|code| !code.is_empty())?;
    let host = params
        .get("host")
        .map(|host| host.trim().to_owned())
        .filter(|host| !host.is_empty())
        .unwrap_or_else(default_host);

    strip(&window, &location);
    Some(PairingRequest { host, code })
}

/// 页面所在来源的 host（含端口）：同源托管时就是 server 地址。
pub fn default_host() -> String {
    web_sys::window()
        .and_then(|window| window.location().host().ok())
        .unwrap_or_default()
}

/// 自报给 server 的设备名（「谁连过」列表展示用）。
pub fn device_label() -> String {
    let host = default_host();
    if host.is_empty() {
        "browser".to_owned()
    } else {
        format!("browser@{host}")
    }
}

/// 把当前地址换成「不带 fragment 的同一地址」。
///
/// 必须 replace 而不是 push：push 会在历史里留下带配对码的那一页。
fn strip(window: &web_sys::Window, location: &web_sys::Location) {
    let Ok(href) = location.href() else {
        return;
    };
    let clean = href.split('#').next().unwrap_or(&href).to_owned();
    if let Ok(history) = window.history() {
        let _ = history.replace_state_with_url(&JsValue::NULL, "", Some(&clean));
    }
}
