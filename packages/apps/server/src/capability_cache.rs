//! ACP agent 能力探测结果缓存。
//!
//! `Capabilities` 命令不再每次现场 spawn agent：结果按 spec 签名缓存，
//! 带 TTL + single-flight + 磁盘水合（冷启动不用重新 probe 所有 agent）。
//! 签名变化（命令/参数/env 改了）= 能力可能变，强制重探。
//!
//! 只缓存 initialize 声明的事实（协议、list/load/resume/close/delete/fork），
//! 不推断、不伪造；agent 实际能不能跑仍由运行时决定。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use acp_runtime::{AcpAgentSpec, probe_capabilities};
use acp_types::AgentCapabilitiesSummary;

/// 缓存有效期。能力随 agent 版本变，但版本不会每分钟变；
/// 10 分钟足够避免重复 spawn，又不会长期用旧能力。
const TTL: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Cached {
    /// 探测时的 spec 签名；变了就重新 probe。
    signature: String,
    capabilities: AgentCapabilitiesSummary,
}

/// 缓存目录：`{home}/capabilities/`，可覆盖。
fn dir() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("AACODE_CAPABILITIES") {
        return Ok(PathBuf::from(path));
    }
    Ok(aacode_config::home().join("capabilities"))
}

/// spec 签名：命令 + 参数 + env（按 key 排序）。同一条命令不同 env 算不同 agent。
fn signature(spec: &AcpAgentSpec) -> String {
    let mut parts = vec![spec.command.clone()];
    parts.extend(spec.args.iter().cloned());
    let mut env: Vec<_> = spec.env.iter().collect();
    env.sort_by_key(|(key, _)| *key);
    for (key, value) in env {
        parts.push(format!("{key}={value}"));
    }
    parts.join("\n")
}

/// 缓存文件名：签名的稳定哈希，避免文件名里有路径/空格等字符。
fn file_name(name: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut hasher);
    format!("{:016x}.json", hasher.finish())
}

type Notify = Arc<dyn Fn(&str, &AgentCapabilitiesSummary) + Send + Sync>;

pub struct CapabilityCache {
    entries: Mutex<HashMap<String, (Cached, Instant)>>,
    /// 同一 agent 的并发请求合并成一次 probe。
    flight: tokio::sync::Mutex<()>,
    dir: PathBuf,
    /// 探测到变化时通知（server 用它广播给所有客户端）。
    notify: Option<Notify>,
}

impl CapabilityCache {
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
    ) -> Result<AgentCapabilitiesSummary, String> {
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
            .expect("能力缓存锁被污染")
            .get(name)
            .map(|(cached, _)| cached.capabilities.clone())
            .or_else(|| {
                let path = self.dir.join(file_name(name));
                std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|text| serde_json::from_str::<Cached>(&text).ok())
                    .map(|cached| cached.capabilities)
            });
        let changed = previous.as_ref() != Some(&fresh);
        self.put(name, Cached { signature: sig, capabilities: fresh.clone() });
        if changed {
            if let Some(notify) = &self.notify {
                notify(name, &fresh);
            }
        }
        Ok(fresh)
    }

    fn cached(&self, name: &str, sig: &str) -> Option<AgentCapabilitiesSummary> {
        let mut entries = self.entries.lock().expect("能力缓存锁被污染");
        if let Some((cached, checked)) = entries.get(name) {
            if cached.signature == sig && checked.elapsed() < TTL {
                return Some(cached.capabilities.clone());
            }
        }
        // 内存没有或过期：尝试从磁盘水合（冷启动时命中上次结果）。
        let path = self.dir.join(file_name(name));
        let text = std::fs::read_to_string(&path).ok()?;
        let cached: Cached = serde_json::from_str(&text).ok()?;
        if cached.signature != sig {
            return None;
        }
        let capabilities = cached.capabilities.clone();
        entries.insert(name.to_owned(), (cached, Instant::now()));
        Some(capabilities)
    }

    fn put(&self, name: &str, cached: Cached) {
        let path = self.dir.join(file_name(name));
        let result = (|| -> Result<(), String> {
            if !self.dir.exists() {
                std::fs::create_dir_all(&self.dir)
                    .map_err(|error| format!("创建 {} 失败: {error}", self.dir.display()))?;
            }
            let text = serde_json::to_string_pretty(&cached)
                .map_err(|error| format!("序列化能力缓存失败: {error}"))?;
            std::fs::write(&path, text)
                .map_err(|error| format!("写入 {} 失败: {error}", path.display()))
        })();
        if let Err(error) = result {
            // 缓存写失败不影响功能：下次再 probe 即可。
            eprintln!("能力缓存写入失败: {error}");
        }
        self.entries
            .lock()
            .expect("能力缓存锁被污染")
            .insert(name.to_owned(), (cached, Instant::now()));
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
        assert!(name.ends_with(".json"));
        let stem = name.trim_end_matches(".json");
        assert!(
            stem.chars().all(|c| c.is_ascii_hexdigit()),
            "unsafe file name stem: {stem:?}"
        );
    }

    #[test]
    fn disk_cache_hydrates_when_signature_matches() {
        let dir = std::env::temp_dir().join(format!("aacode-cap-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let spec = AcpAgentSpec::from_command("opencode");
        let sig = signature(&spec);
        let cached = Cached {
            signature: sig.clone(),
            capabilities: AgentCapabilitiesSummary {
                protocol: "v1".into(),
                load: true,
                list: true,
                ..Default::default()
            },
        };
        std::fs::write(
            dir.join(file_name("opencode")),
            serde_json::to_string(&cached).unwrap(),
        )
        .unwrap();
        let cache = CapabilityCache {
            entries: Mutex::new(HashMap::new()),
            flight: tokio::sync::Mutex::new(()),
            dir: dir.clone(),
            notify: None,
        };
        let hit = cache.cached("opencode", &sig).expect("应从磁盘水合");
        assert_eq!(hit.protocol, "v1");
        assert!(hit.list);
        // 签名不同则不命中（防止旧能力被用到新命令上）。
        let mut other = spec.clone();
        other.args.push("acp".into());
        assert!(cache.cached("opencode", &signature(&other)).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
