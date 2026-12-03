//! ACP Registry 的 agent 品牌图标：按 agent id 拼官方 CDN URL，
//! 下载后缓存到本地，供 iced 侧以外部 SVG 渲染。
//!
//! 对齐 t3code `packages/contracts/src/acpRegistry.ts:16-23`：
//! `https://cdn.agentclientprotocol.com/registry/v1/latest/{agentId}.svg`。
//! agent id 非法 / 下载失败时返回 None，调用方回退通用 ACP glyph。

use std::path::{Path, PathBuf};
use std::time::Duration;

const ACP_REGISTRY_CDN: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest";
/// SVG 体积上限（与 ACP Registry 索引一致，1MiB）。
const MAX_ICON_BYTES: usize = 1024 * 1024;

/// agent id 合法字符：`[a-z0-9][a-z0-9._-]*`（t3code 同款）。
fn is_valid_agent_id(agent_id: &str) -> bool {
    let mut chars = agent_id.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() || first.is_ascii_digit() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

/// agent id → 官方 CDN SVG URL。非法 id 返回 None。
fn icon_url(agent_id: &str) -> Option<String> {
    if !is_valid_agent_id(agent_id) {
        return None;
    }
    Some(format!("{ACP_REGISTRY_CDN}/{agent_id}.svg"))
}

/// 本地缓存路径：`$AACODE_HOME/icons/{agent_id}.svg`。非法 id 返回 None。
fn cache_path(agent_id: &str) -> Option<PathBuf> {
    if !is_valid_agent_id(agent_id) {
        return None;
    }
    Some(aacode_util::home().join("icons").join(format!("{agent_id}.svg")))
}

/// 已有缓存时返回路径，否则 None。
pub fn cached_icon(agent_id: &str) -> Option<PathBuf> {
    let path = cache_path(agent_id)?;
    path.is_file().then_some(path)
}

/// 已有缓存时返回 SVG 字节（进程内缓存，避免每帧读盘）。否则 None。
///
/// 视图每帧重建，`SettingItem` 需要 `Arc<Vec<u8>>` 交给 2× 超采样光栅化；
/// 按 agent id 缓存已读入的字节，命中后不再触碰文件系统。
pub fn cached_icon_bytes(agent_id: &str) -> Option<std::sync::Arc<Vec<u8>>> {
    use std::sync::Arc;

    if let Some(bytes) = ICON_BYTES_CACHE
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .expect("图标字节缓存锁")
        .get(agent_id)
    {
        return Some(bytes.clone());
    }
    let path = cached_icon(agent_id)?;
    let bytes = Arc::new(std::fs::read(path).ok()?);
    ICON_BYTES_CACHE
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .expect("图标字节缓存锁")
        .insert(agent_id.to_owned(), bytes.clone());
    Some(bytes)
}

/// `agent id → 已读入的 SVG 字节`。下载覆盖同名文件后需清理对应条目。
static ICON_BYTES_CACHE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<Vec<u8>>>>,
> = std::sync::OnceLock::new();

/// 下载 agent 图标并写入缓存，成功返回本地路径。
/// 网络错误 / 非 200 / 超限 / 写入失败均返回 None（静默 fallback）。
pub async fn download_icon(agent_id: String) -> Option<PathBuf> {
    use aa_http_client::{AsyncBody, HttpClient, HttpRequestExt, Method, Request, read_body};

    let url = icon_url(&agent_id)?;
    let client = aa_reqwest_client::ReqwestClient::builder()
        .read_timeout(Duration::from_secs(30))
        .build()
        .ok()?;
    let request = Request::builder()
        .method(Method::GET)
        .uri(&url)
        .timeout(Duration::from_secs(60))
        .body(AsyncBody::empty())
        .ok()?;
    let mut response = client.send(request).await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let bytes = read_body(&mut response).await.ok()?;
    if bytes.is_empty() || bytes.len() > MAX_ICON_BYTES {
        return None;
    }
    let path = cache_path(&agent_id)?;
    let svg = String::from_utf8(bytes).ok()?;
    aacode_util::fs::write_private(&path, &svg).ok()?;
    // 同名文件被覆盖：清掉进程内字节缓存，下一帧重新读盘。
    if let Some(cache) = ICON_BYTES_CACHE.get() {
        cache.lock().expect("图标字节缓存锁").remove(&agent_id);
    }
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_url_uses_official_cdn_and_rejects_bad_ids() {
        assert_eq!(
            icon_url("glm-acp-agent").as_deref(),
            Some("https://cdn.agentclientprotocol.com/registry/v1/latest/glm-acp-agent.svg"),
        );
        assert_eq!(
            icon_url("codebuddy-code").as_deref(),
            Some("https://cdn.agentclientprotocol.com/registry/v1/latest/codebuddy-code.svg"),
        );
        for bad in ["", "-bad", "Bad", "has space", "path/traversal", "é"] {
            assert_eq!(icon_url(bad), None, "非法 id 应拒绝: {bad}");
        }
    }

    #[test]
    fn cache_path_is_under_aacode_home_icons() {
        let path = cache_path("glm-acp-agent").unwrap();
        assert_eq!(path.file_name().unwrap(), "glm-acp-agent.svg");
        assert_eq!(path.parent().unwrap().file_name().unwrap(), "icons");
    }
}
