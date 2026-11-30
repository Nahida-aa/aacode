//! 官方 ACP Registry 索引：下载、缓存、按 agent id 查询。
//!
//! 索引地址对齐 t3code：`https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json`。
//! 只用到 `distribution` 里的 npx / uvx（aacode 不代下载 binary 归档）；
//! 索引拉不到时回退上次缓存，保证离线也能启动已配置的 registry agent。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 官方索引地址。
pub const DEFAULT_REGISTRY_URL: &str =
    "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";

/// 索引体积上限（t3code 同样限制 1MiB）。
const MAX_INDEX_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct RegistryIndex {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub agents: Vec<RegistryAgent>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RegistryAgent {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub distribution: RegistryDistribution,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct RegistryDistribution {
    /// 平台相关的预编译包。只判断「有没有」，不下载（见模块注释）。
    #[serde(default)]
    pub binary: Option<serde_json::Value>,
    #[serde(default)]
    pub npx: Option<RegistryPackage>,
    #[serde(default)]
    pub uvx: Option<RegistryPackage>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RegistryPackage {
    /// npx 是 `包名@精确版本`，uvx 是 `包名@版本` 或 `包名==版本`。
    pub package: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

impl RegistryIndex {
    pub fn find(&self, agent_id: &str) -> Option<&RegistryAgent> {
        self.agents.iter().find(|agent| agent.id == agent_id)
    }
}

/// 索引来源：`AACODE_ACP_REGISTRY_URL` 可覆盖成其它 URL 或本地文件（测试/内网镜像）。
fn index_source() -> String {
    std::env::var("AACODE_ACP_REGISTRY_URL").unwrap_or_else(|_| DEFAULT_REGISTRY_URL.to_owned())
}

/// 缓存文件与 settings.jsonc 同目录，离线时复用上次成功拉取的索引。
fn cache_path() -> Result<PathBuf, String> {
    // 跟 home 走（而不是跟 settings 文件走）：dev 用独立 home 时缓存也不污染正式数据。
    Ok(aacode_config::home().join("acp_registry.json"))
}

/// 只读本地缓存（不联网）：server 启动时先用它解析 registry agent。
///
/// 拉取或解析失败都返回 `None`，由调用方等后台刷新再补上。
pub fn load_cached_index() -> Option<RegistryIndex> {
    read_local(&cache_path().ok()?).ok()
}

/// 载入索引：本地文件直接读；http(s) 下载后写缓存，失败时回退缓存。
pub async fn load_index() -> Result<RegistryIndex, String> {
    let source = index_source();
    if source.starts_with("http://") || source.starts_with("https://") {
        return match fetch(&source).await {
            Ok(index) => {
                if let Ok(path) = cache_path()
                    && let Err(error) = write_local(&path, &index)
                {
                    eprintln!("写 ACP Registry 缓存失败: {error}");
                }
                Ok(index)
            }
            Err(error) => read_local(&cache_path()?)
                .map_err(|cache_error| format!("{error}；缓存也不可用: {cache_error}")),
        };
    }
    read_local(Path::new(&source))
}

fn parse(text: &str) -> Result<RegistryIndex, String> {
    serde_json::from_str(text).map_err(|error| format!("解析 ACP Registry 索引失败: {error}"))
}

fn read_local(path: &Path) -> Result<RegistryIndex, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("读取 ACP Registry 索引 {} 失败: {error}", path.display()))?;
    parse(&text)
}

fn write_local(path: &Path, index: &RegistryIndex) -> Result<(), String> {
    let text = serde_json::to_string(index)
        .map_err(|error| format!("序列化 ACP Registry 索引失败: {error}"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("创建 {} 失败: {error}", parent.display()))?;
    }
    std::fs::write(path, text).map_err(|error| format!("写入 {} 失败: {error}", path.display()))
}

async fn fetch(url: &str) -> Result<RegistryIndex, String> {
    use aa_http_client::{AsyncBody, HttpClient, HttpRequestExt, Method, Request, read_body};

    let client = aa_reqwest_client::ReqwestClient::builder()
        .read_timeout(Duration::from_secs(30))
        .build()
        .map_err(|error| format!("构建 HTTP 客户端失败: {error}"))?;
    let request = Request::builder()
        .method(Method::GET)
        .uri(url)
        .timeout(Duration::from_secs(60))
        .body(AsyncBody::empty())
        .map_err(|error| format!("构造请求失败: {error}"))?;
    let mut response = client
        .send(request)
        .await
        .map_err(|error| format!("请求 {url} 失败: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("请求 {url} 返回 HTTP {}", response.status().as_u16()));
    }
    let body = read_body(&mut response)
        .await
        .map_err(|error| format!("读取 {url} 响应失败: {error}"))?;
    if body.len() > MAX_INDEX_BYTES {
        return Err(format!("ACP Registry 索引超过 {MAX_INDEX_BYTES} 字节上限"));
    }
    parse(&String::from_utf8_lossy(&body))
}

#[cfg(test)]
mod tests {
    use super::parse;

    /// 最小索引：npx / uvx / binary 三种分发都能解出来。
    #[test]
    fn registry_entries_are_parsed() {
        let index = parse(
            r#"{
                "version": "1.0.0",
                "agents": [
                    {
                        "id": "devin",
                        "name": "Devin",
                        "version": "0.1.0",
                        "description": "Devin ACP",
                        "distribution": {
                            "npx": { "package": "@devin/acp@0.1.0", "args": ["serve"], "env": { "K": "v" } }
                        }
                    },
                    {
                        "id": "binary-only",
                        "name": "Binary",
                        "distribution": {
                            "binary": { "linux-x86_64": { "archive": "https://example.com/a.tar.gz", "cmd": "a" } }
                        }
                    }
                ]
            }"#,
        )
        .unwrap();
        let devin = index.find("devin").unwrap();
        let npx = devin.distribution.npx.as_ref().unwrap();
        assert_eq!(npx.package, "@devin/acp@0.1.0");
        assert_eq!(npx.args, ["serve"]);
        assert_eq!(npx.env.get("K").map(String::as_str), Some("v"));
        assert!(index.find("binary-only").unwrap().distribution.binary.is_some());
        assert!(index.find("missing").is_none());
    }
}
