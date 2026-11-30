//! 模型目录：bundle manifest（离线基线）+ 远端刷新（versions 门控）。
//!
//! 直接复用 t3code 的 model-manifest.json（见 assets/），按其 updatedAt 判断是否需要更新。
//! manifest 的 providers key 是 t3code 的 driver 名（codex/claudeAgent/antigravity），
//! 我们用 ACP agent id，通过 `provider_key_for_agent` 映射；映射不到的 agent
//! （如 opencode/glm）的模型列表来自 capability probe（见 capability_cache）。
//!
//! 这与 t3code 自身做法一致：manifest 只覆盖少数 provider，其余靠 probe。

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use acp_types::AgentModelInfo;
use serde::{Deserialize, Serialize};

const BUNDLE: &str = include_str!("../assets/model-manifest.json");
const CDN_URL: &str =
    "https://raw.githubusercontent.com/pingdotgg/t3code/main/apps/server/src/provider/model-manifest.json";
/// 远端 manifest 的按需刷新间隔（对齐 t3code 的 5min on-demand TTL）。
const ON_DEMAND_TTL: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ManifestModel {
    slug: String,
    name: String,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ProviderModels {
    #[serde(default)]
    models: Vec<ManifestModel>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Manifest {
    #[serde(default)]
    version: u32,
    #[serde(default, rename = "updatedAt")]
    updated_at: String,
    #[serde(default)]
    providers: std::collections::BTreeMap<String, ProviderModels>,
}

/// 磁盘缓存文件（带 updatedAt，防止旧缓存覆盖新 bundle）。
fn cache_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("AACODE_MODEL_MANIFEST") {
        return Ok(PathBuf::from(path));
    }
    Ok(aacode_config::home().join("model-manifest.json"))
}

pub struct ModelCatalog {
    manifest: Mutex<Manifest>,
    last_refresh: Mutex<Option<Instant>>,
    path: PathBuf,
    client: reqwest::Client,
}

impl ModelCatalog {
    /// 启动加载：bundle 优先；磁盘缓存若 updatedAt 更新则覆盖 bundle。
    pub fn load() -> Result<Self, String> {
        let mut manifest: Manifest =
            serde_json::from_str(BUNDLE).map_err(|error| format!("解析 bundle manifest 失败: {error}"))?;
        let path = cache_path()?;
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(cached) = serde_json::from_str::<Manifest>(&text) {
                if cached.updated_at > manifest.updated_at {
                    manifest = cached;
                }
            }
        }
        Ok(Self {
            manifest: Mutex::new(manifest),
            last_refresh: Mutex::new(None),
            path,
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .map_err(|error| format!("构造 HTTP client 失败: {error}"))?,
        })
    }

    /// agent id → t3code manifest 的 provider key。映射不到返回 None（靠 probe）。
    fn provider_key_for_agent(agent: &str) -> Option<&'static str> {
        match agent {
            "codex" | "codex-acp" => Some("codex"),
            "claude" | "claude-acp" | "claudeAgent" => Some("claudeAgent"),
            "antigravity" | "antigravity-acp" => Some("antigravity"),
            _ => None,
        }
    }

    /// 查 manifest 里的模型（映射不到或没有则空）。
    pub fn models_for(&self, agent: &str) -> Vec<AgentModelInfo> {
        let Some(key) = Self::provider_key_for_agent(agent) else {
            return Vec::new();
        };
        self.manifest
            .lock()
            .expect("manifest 锁被污染")
            .providers
            .get(key)
            .map(|provider| {
                provider
                    .models
                    .iter()
                    .map(|model| AgentModelInfo {
                        value: model.slug.clone(),
                        name: model.name.clone(),
                        current: false,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 用户打开模型 picker 时的显式刷新：TTL 内跳过；否则拉 CDN，
    /// updatedAt 没变就不写盘、不通知；变了则替换内存 + 写盘，返回是否有变化。
    pub async fn refresh_if_needed(&self) -> bool {
        {
            let last = self.last_refresh.lock().expect("刷新锁被污染");
            if let Some(at) = *last {
                if at.elapsed() < ON_DEMAND_TTL {
                    return false;
                }
            }
        }
        *self.last_refresh.lock().expect("刷新锁被污染") = Some(Instant::now());

        let response = match self.client.get(CDN_URL).send().await {
            Ok(response) => response,
            Err(error) => {
                eprintln!("拉取模型 manifest 失败（保留现有目录）: {error}");
                return false;
            }
        };
        let fresh: Manifest = match response.json().await {
            Ok(manifest) => manifest,
            Err(error) => {
                eprintln!("解析模型 manifest 失败（保留现有目录）: {error}");
                return false;
            }
        };
        let changed = {
            let current = self.manifest.lock().expect("manifest 锁被污染");
            fresh.updated_at > current.updated_at
        };
        if !changed {
            return false;
        }
        let text = match serde_json::to_string_pretty(&fresh) {
            Ok(text) => text,
            Err(error) => {
                eprintln!("序列化模型 manifest 失败: {error}");
                return false;
            }
        };
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(error) = std::fs::write(&self.path, text) {
            eprintln!("写入模型 manifest 缓存失败: {error}");
        }
        *self.manifest.lock().expect("manifest 锁被污染") = fresh;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_parses_and_has_providers() {
        let manifest: Manifest = serde_json::from_str(BUNDLE).unwrap();
        assert!(manifest.version >= 1);
        assert!(!manifest.updated_at.is_empty());
        assert!(manifest.providers.contains_key("codex"));
    }

    #[test]
    fn agent_mapping() {
        assert_eq!(ModelCatalog::provider_key_for_agent("codex-acp"), Some("codex"));
        assert_eq!(ModelCatalog::provider_key_for_agent("claude-acp"), Some("claudeAgent"));
        assert_eq!(ModelCatalog::provider_key_for_agent("opencode"), None);
    }
}
