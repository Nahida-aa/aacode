//! ACP agent 能力探测结果缓存。
//!
//! `Capabilities` 命令不再每次现场 spawn agent：结果按 spec 签名缓存，
//! 带 TTL + single-flight + 磁盘水合（冷启动不用重新 probe 所有 agent）。
//! 签名变化（命令/参数/env 改了）= 能力可能变，强制重探。
//!
//! 缓存的是 agent 通过 ACP 声明/探测出的事实：initialize 的能力
//! （协议、list/load/resume/close/delete/fork）与一次临时 session 探测出的
//! 模型列表、每个模型各自的 config options。不推断、不伪造；
//! agent 实际能不能跑仍由运行时决定。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acp_runtime::{AcpAgentSpec, probe_capabilities};
use acp_types::AcpConfigurationProbeResult;

/// 缓存有效期。能力随 agent 版本变，但版本不会每分钟变；
/// 10 分钟足够避免重复 spawn，又不会长期用旧能力。
const TTL: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, serde::Serialize)]
struct CacheEntry {
    /// 探测时的 spec 签名；变了就重新 probe。
    signature: String,
    /// probe 的配置/目录结果（能力位嵌套在 result.capabilities）。
    result: AcpConfigurationProbeResult,
}

/// 旧版磁盘缓存：能力位与模型字段平铺在 `capabilities` 下。
/// 为了不因类型拆分让已有缓存失效，读取时迁移到新结构。
#[derive(serde::Deserialize)]
struct LegacyCacheEntry {
    signature: String,
    capabilities: LegacyResult,
}

#[derive(serde::Deserialize)]
struct LegacyResult {
    #[serde(default)]
    protocol: String,
    #[serde(default)]
    load: bool,
    #[serde(default)]
    list: bool,
    #[serde(default)]
    resume: bool,
    #[serde(default)]
    close: bool,
    #[serde(default)]
    delete: bool,
    #[serde(default)]
    fork: bool,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    models: Vec<acp_types::AgentModelInfo>,
    #[serde(default)]
    model_options: std::collections::BTreeMap<String, Vec<acp_types::ConfigOption>>,
}

#[derive(serde::Deserialize)]
struct NewCacheEntry {
    signature: String,
    #[serde(alias = "capabilities")]
    result: AcpConfigurationProbeResult,
}

impl<'de> serde::Deserialize<'de> for CacheEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // 先落到 Value，再分别尝试新格式和旧格式（旧格式能力位平铺在 capabilities 下）。
        let value = serde_json::Value::deserialize(deserializer)?;
        if let Ok(new) = serde_json::from_value::<NewCacheEntry>(value.clone()) {
            return Ok(CacheEntry { signature: new.signature, result: new.result });
        }
        let legacy: LegacyCacheEntry = serde_json::from_value(value)
            .map_err(serde::de::Error::custom)?;
        Ok(CacheEntry {
            signature: legacy.signature,
            result: AcpConfigurationProbeResult {
                capabilities: acp_types::AcpProbeCapabilities {
                    protocol: legacy.capabilities.protocol,
                    load: legacy.capabilities.load,
                    list: legacy.capabilities.list,
                    resume: legacy.capabilities.resume,
                    close: legacy.capabilities.close,
                    delete: legacy.capabilities.delete,
                    fork: legacy.capabilities.fork,
                    providers: None,
                    initialize_response: None,
                },
                agent_version: legacy.capabilities.version,
                models: legacy.capabilities.models,
                models_discovered_from_select: false,
                model_options: legacy.capabilities.model_options,
            },
        })
    }
}

/// 每模型 options 的独立缓存，对应 T3 Code 的 `AcpRegistryLearnedModelOptions`
/// （packages/provider-acp-registry/src/server/learnedModelOptions.ts:24）。
/// 缓存文件 `acp-model-options-<hash>.json` 也与该类型同名同格式；与模型列表分开存：
/// 列表可能成功而 options 探测失败，两者独立失效。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct LearnedModelOptions {
    /// 绑定 agent 身份（spec 签名），变了就忽略旧缓存。
    binding: String,
    /// agent 自报版本，变了就清空重建。
    version: Option<String>,
    /// model id → 该模型专属的 config options。
    models: std::collections::BTreeMap<String, Vec<acp_types::ConfigOption>>,
}

/// 缓存目录：`{home}/caches/`，可覆盖（对齐 t3code 的 caches/）。
fn dir() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("AACODE_CACHES") {
        return Ok(PathBuf::from(path));
    }
    Ok(aacode_util::home().join("caches"))
}

/// 主缓存文件名：`<agent-id>.json`（对齐 t3code 的 acpRegistry_codebuddy_code.json）。
/// 文件名只做显示；真正的失效校验靠 CacheEntry.signature。
fn file_name(agent: &str) -> String {
    let safe: String = agent
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' { c } else { '_' })
        .collect();
    format!("{safe}.json")
}

/// 每模型 options 文件名：`acp-model-options-<binding-hash>.json`（对齐 t3code）。
fn model_options_file_name(binding: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    binding.hash(&mut hasher);
    format!("acp-model-options-{:016x}.json", hasher.finish())
}

/// spec 签名：命令 + 参数 + env（key 明文 + 值的哈希）。
///
/// env 可能含 API key（见 packages/agents/src/config.rs），**绝不写明文_value**；
/// 只写 key 和值的短哈希，既能检测 env 变化又不会泄露密钥。
fn signature(spec: &AcpAgentSpec) -> String {
    use std::hash::{Hash, Hasher};
    let mut parts = vec![spec.command.clone()];
    parts.extend(spec.args.iter().cloned());
    let mut env: Vec<_> = spec.env.iter().collect();
    env.sort_by_key(|(key, _)| *key);
    for (key, value) in env {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        value.hash(&mut hasher);
        parts.push(format!("{key}={:016x}", hasher.finish()));
    }
    parts.join("\n")
}

type Notify = Arc<dyn Fn(&str, &AcpConfigurationProbeResult) + Send + Sync>;

pub struct AcpEnrichmentCache {
    entries: Mutex<HashMap<String, (CacheEntry, Instant)>>,
    /// 同一 agent 的并发请求合并成一次 probe。
    flight: tokio::sync::Mutex<()>,
    dir: PathBuf,
    /// 探测到变化时通知（server 用它广播给所有客户端）。
    notify: Option<Notify>,
}

impl AcpEnrichmentCache {
    /// 启动加载：只建目录，不联网、不 probe。磁盘缓存在首次查询时按需读。
    pub fn load(notify: Option<Notify>) -> Result<Self, String> {
        let dir = dir()?;
        Ok(Self {
            entries: Mutex::new(HashMap::new()),
            flight: tokio::sync::Mutex::new(()),
            dir,
            notify,
        })
    }

    /// 取能力：命中（签名一致且未过期）直接返回；否则 probe 并写回。
    pub async fn get(
        &self,
        name: &str,
        spec: &AcpAgentSpec,
    ) -> Result<AcpConfigurationProbeResult, String> {
        let sig = signature(spec);
        if let Some(hit) = self.cached(name, &sig) {
            return Ok(hit);
        }
        let _guard = self.flight.lock().await;
        // 拿锁后再查一次：并发请求可能已经探测完。
        if let Some(hit) = self.cached(name, &sig) {
            return Ok(hit);
        }
        let fresh = probe_capabilities(spec).await.map_err(|error| error.to_string())?;
        // 与上一次有效结果比较：变了才通知（首探也算变化）。
        let previous = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(name)
            .map(|(cached, _)| cached.result.clone())
            .or_else(|| self.read_main(name, &sig).map(|cached| cached.result));
        let changed = previous.as_ref() != Some(&fresh);
        self.put(name, &sig, &fresh);
        if changed {
            if let Some(notify) = &self.notify {
                notify(name, &fresh);
            }
        }
        Ok(fresh)
    }

    /// 读主缓存 + 独立的每模型 options 缓存。
    fn cached(&self, name: &str, sig: &str) -> Option<AcpConfigurationProbeResult> {
        let mut entries = self.entries.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut capabilities = if let Some((cached, checked)) = entries.get(name) {
            if cached.signature != sig || checked.elapsed() >= TTL {
                return None;
            }
            cached.result.clone()
        } else {
            let cached = self.read_main(name, sig)?;
            let capabilities = cached.result.clone();
            entries.insert(name.to_owned(), (cached, Instant::now()));
            capabilities
        };
        // options 独立水合：binding/version 不匹配就留空，不拖累模型列表。
        if capabilities.model_options.is_empty() {
            if let Some(options) = self.read_model_options(sig, capabilities.agent_version.as_deref()) {
                capabilities.model_options = options;
            }
        }
        Some(capabilities)
    }

    fn read_main(&self, name: &str, sig: &str) -> Option<CacheEntry> {
        let path = self.dir.join(file_name(name));
        let text = std::fs::read_to_string(&path).ok()?;
        let cached: CacheEntry = serde_json::from_str(&text).ok()?;
        (cached.signature == sig).then_some(cached)
    }

    fn read_model_options(
        &self,
        binding: &str,
        version: Option<&str>,
    ) -> Option<std::collections::BTreeMap<String, Vec<acp_types::ConfigOption>>> {
        let path = self.dir.join(model_options_file_name(binding));
        let text = std::fs::read_to_string(&path).ok()?;
        let stored: LearnedModelOptions = serde_json::from_str(&text).ok()?;
        if stored.binding != binding || stored.version.as_deref() != version {
            return None;
        }
        Some(stored.models)
    }

    /// 原子写：临时文件 + rename，避免读到半截 JSON；unix 下收紧到 0600
    /// （缓存可能含 agent 配置派生的信息，对齐 settings / storage 的做法）。
    fn write_json<T: serde::Serialize>(&self, path: &Path, value: &T) -> Result<(), String> {
        if !self.dir.exists() {
            std::fs::create_dir_all(&self.dir)
                .map_err(|error| format!("创建 {} 失败: {error}", self.dir.display()))?;
        }
        let text = serde_json::to_string_pretty(value)
            .map_err(|error| format!("序列化缓存失败: {error}"))?;
        let temp = path.with_extension("tmp");
        std::fs::write(&temp, text)
            .map_err(|error| format!("写入 {} 失败: {error}", temp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&temp, path)
            .map_err(|error| format!("重命名 {} 失败: {error}", path.display()))
    }

    /// 写两个文件：主缓存（能力+模型列表）和每模型 options（独立失效）。
    fn put(&self, name: &str, sig: &str, capabilities: &AcpConfigurationProbeResult) {
        // 主文件不重复存 model_options。
        let mut main_caps = capabilities.clone();
        main_caps.model_options.clear();
        let main = CacheEntry { signature: sig.to_owned(), result: main_caps };
        if let Err(error) = self.write_json(&self.dir.join(file_name(name)), &main) {
            eprintln!("能力缓存写入失败: {error}");
        }

        // options 文件独立存，带 binding + version。
        if !capabilities.model_options.is_empty() {
            let options = LearnedModelOptions {
                binding: sig.to_owned(),
                version: capabilities.agent_version.clone(),
                models: capabilities.model_options.clone(),
            };
            if let Err(error) = self.write_json(
                &self.dir.join(model_options_file_name(sig)),
                &options,
            ) {
                eprintln!("模型 options 缓存写入失败: {error}");
            }
        }

        self.entries.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(
            name.to_owned(),
            (CacheEntry { signature: sig.to_owned(), result: capabilities.clone() }, Instant::now()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_changes_with_args() {
        let a = AcpAgentSpec::from_command("opencode");
        let mut b = a.clone();
        b.args.push("acp".into());
        assert_ne!(signature(&a), signature(&b));
    }

    #[test]
    fn file_name_is_safe() {
        let name = file_name("opencode/with space");
        assert_eq!(name, "opencode_with_space.json");
        let options = model_options_file_name("sig");
        assert!(options.starts_with("acp-model-options-"));
        assert!(options.ends_with(".json"));
    }

    #[test]
    fn model_options_hydrate_independently() {
        let dir = std::env::temp_dir().join(format!("aacode-options-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let binding = "sig-v1";
        let stored = LearnedModelOptions {
            binding: binding.to_owned(),
            version: Some("2.188.0".into()),
            models: [(
                "glm-5.3".to_owned(),
                vec![acp_types::ConfigOption {
                    config_id: "thought_level".into(),
                    name: "Deep Thinking".into(),
                    description: None,
                    category: "thought_level".into(),
                    kind: acp_types::ConfigOptionKind::Select {
                        current_value: Some("high".into()),
                        options: vec![acp_types::ConfigOptionValue {
                            value: "high".into(),
                            name: "High".into(),
                            description: None,
                            group: None,
                        }],
                    },
                }],
            )]
            .into_iter()
            .collect(),
        };
        std::fs::write(
            dir.join(model_options_file_name(binding)),
            serde_json::to_string(&stored).unwrap(),
        )
        .unwrap();
        let cache = AcpEnrichmentCache {
            entries: Mutex::new(HashMap::new()),
            flight: tokio::sync::Mutex::new(()),
            dir: dir.clone(),
            notify: None,
        };
        // version 匹配才水合。
        let hit = cache.read_model_options(binding, Some("2.188.0"));
        assert!(hit.is_some_and(|map| map.contains_key("glm-5.3")));
        // version 不匹配则忽略（agent 升级后选项可能变）。
        assert!(cache.read_model_options(binding, Some("2.200.0")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_cache_hydrates_when_signature_matches() {
        let dir = std::env::temp_dir().join(format!("aacode-cap-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let spec = AcpAgentSpec::from_command("opencode");
        let sig = signature(&spec);
        let cached = CacheEntry {
            signature: sig.clone(),
            result: AcpConfigurationProbeResult {
                capabilities: acp_types::AcpProbeCapabilities {
                    protocol: "v1".into(),
                    load: true,
                    list: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        };
        std::fs::write(
            dir.join(file_name("opencode")),
            serde_json::to_string(&cached).unwrap(),
        )
        .unwrap();
        let cache = AcpEnrichmentCache {
            entries: Mutex::new(HashMap::new()),
            flight: tokio::sync::Mutex::new(()),
            dir: dir.clone(),
            notify: None,
        };
        let hit = cache.cached("opencode", &sig).expect("应从磁盘水合");
        assert_eq!(hit.capabilities.protocol, "v1");
        assert!(hit.capabilities.list);
        // 签名不同则不命中（防止旧能力被用到新命令上）。
        let mut other = spec.clone();
        other.args.push("acp".into());
        assert!(cache.cached("opencode", &signature(&other)).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_disk_cache_migrates_to_nested_result() {
        // 旧格式：capabilities 平铺 protocol/load/version/models。
        let legacy = r#"{
            "signature": "sig-legacy",
            "capabilities": {
                "protocol": "v2",
                "load": true,
                "list": true,
                "resume": false,
                "close": true,
                "delete": false,
                "fork": false,
                "version": "9.9.9",
                "models": [],
                "model_options": {}
            }
        }"#;
        let entry: CacheEntry = serde_json::from_str(legacy).expect("旧缓存应能迁移");
        assert_eq!(entry.signature, "sig-legacy");
        assert_eq!(entry.result.capabilities.protocol, "v2");
        assert!(entry.result.capabilities.load);
        assert_eq!(entry.result.agent_version.as_deref(), Some("9.9.9"));
        assert!(!entry.result.models_discovered_from_select);
    }
}
