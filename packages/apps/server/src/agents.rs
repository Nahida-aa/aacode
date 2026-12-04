//! server 侧的 agent 配置与运行态列表。
//!
//! 两条来源，读时合并、写时只写前者：
//! - `configured`：`settings.jsonc` 的 `agent_provider_instances` 段（用户意图，落盘）；
//! - `discovered`：server 从 PATH 探测到的常见 ACP（只存内存，永不写回设置）。
//!
//! 探测由客户端请求驱动（`AgentList` / 改配置后），带 TTL 与 single-flight：
//! 先回当前列表，后台探测完成且有变化时再沿 server 配置流推一份 `agent_provider_statuses`。
//! 严格 ACP：不按 agent 名写能力分支，能力只从 initialize 声明读。

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use acp_runtime::{AcpAgentSpec, list_agent_sessions, probe_capabilities};
use acp_types::{
    AcpProbeResult, AgentProvider, AgentProviderInstanceSettings, AgentSource, AgentStatus,
    DiscoveredAgentSession, ImportSelection, ResolvedAgent,
};
use aacode_agents::{
    RegistryIndex, discover_local, load_cached_index, load_index, load_instances, resolve,
    save_instances, settings_path, validate_instances,
};

/// PATH 探测的最小间隔（对齐 t3code 的 10s 缓存）：探测本身很便宜，
/// 但 PATH 里可能有网络盘，不能每个请求都扫。
const PROBE_TTL: Duration = Duration::from_secs(10);
/// registry 索引是网络请求，刷新间隔长得多。
const INDEX_TTL: Duration = Duration::from_secs(600);

struct Current {
    agents: Vec<ResolvedAgent>,
}

pub struct AgentRegistry {
    /// 用户配置：增删改都在它上面做，再整体落盘。
    configured: Mutex<Vec<AgentProviderInstanceSettings>>,
    /// PATH 探测结果：只存内存，不落盘。
    discovered: Mutex<Vec<AgentProviderInstanceSettings>>,
    /// ACP Registry 索引；启动时先用本地缓存，后台刷新再替换。
    index: Mutex<Option<RegistryIndex>>,
    current: Mutex<Current>,
    last_probe: Mutex<Option<Instant>>,
    last_index: Mutex<Option<Instant>>,
    /// 并发请求合并成一次探测。
    refresh_lock: tokio::sync::Mutex<()>,
    /// settings.jsonc 路径：`agent_provider_instances` 段落盘在这里。
    settings_path: PathBuf,
}

impl AgentRegistry {
    /// 启动加载：只读本地（设置文件 + registry 缓存），不联网、不阻塞监听端口。
    pub fn load() -> Result<Self, String> {
        let settings_path = settings_path();
        let configured = load_instances(&settings_path)?;
        let discovered = discover_local();
        let index = load_cached_index();
        let agents = merge(&configured, &discovered, index.as_ref());
        Ok(Self {
            configured: Mutex::new(configured),
            discovered: Mutex::new(discovered),
            index: Mutex::new(index),
            current: Mutex::new(Current { agents }),
            // 启动时刚扫过，短时间内不必再扫。
            last_probe: Mutex::new(Some(Instant::now())),
            // 缓存索引可能过期：第一次请求时联网校验一次。
            last_index: Mutex::new(None),
            refresh_lock: tokio::sync::Mutex::new(()),
            settings_path,
        })
    }

    /// 全量替换用户配置：校验 → 落盘 → 重新合并。
    ///
    /// 返回值只在列表真的变化时非空（调用方据此决定是否广播）。
    pub fn set(
        &self,
        instances: Vec<AgentProviderInstanceSettings>,
    ) -> Result<Option<Vec<AgentProvider>>, String> {
        validate_instances(&instances)?;
        // 先落盘再换内存：写失败时运行态保持原样，不会「看着生效了，重启就丢」。
        save_instances(&self.settings_path, &instances)?;
        *self.configured.lock().expect("agents 配置锁被污染") = instances;
        Ok(self.rebuild())
    }

    /// 新增一个 agent 实例（CLI `/agent add`、GUI 的 Add agent）。
    ///
    /// 标识就是 `agent_id`（对齐 t3code 的 `instanceId`）：`command` 为空表示
    /// 按 registry 里的该 agent 解析分发，非空表示用本机可执行文件启动。
    /// 只追加到用户配置：PATH 探测出来的条目永远不会因为一次 Add 被写进设置。
    pub fn add(
        &self,
        agent_id: String,
        command: String,
        args: Vec<String>,
    ) -> Result<Option<Vec<AgentProvider>>, String> {
        let mut instance = AgentProviderInstanceSettings::custom(agent_id, command, args);
        if instance.command.trim().is_empty() {
            instance.source = AgentSource::Registry;
        }
        let mut configured = self
            .configured
            .lock()
            .expect("agents 配置锁被污染")
            .clone();
        configured.push(instance);
        self.set(configured)
    }

    /// 请求驱动的刷新：PATH 探测（10s TTL）+ registry 索引（10min TTL）。
    ///
    /// 变化时返回新列表；没有变化返回 `None`（调用方不必广播）。
    pub async fn refresh(&self) -> Option<Vec<AgentProvider>> {
        // single-flight：并发请求共用一次探测，后到者拿锁后 TTL 已刷新就直接返回。
        let _guard = self.refresh_lock.lock().await;

        let probe_due = ttl_expired(&self.last_probe, PROBE_TTL);
        let index_due = self.has_registry_instances()
            && ttl_expired(&self.last_index, INDEX_TTL);
        if !probe_due && !index_due {
            return None;
        }

        if probe_due {
            *self.discovered.lock().expect("探测锁被污染") = discover_local();
            *self.last_probe.lock().expect("探测时间锁被污染") = Some(Instant::now());
        }
        if index_due {
            match load_index().await {
                Ok(index) => *self.index.lock().expect("registry 索引锁被污染") = Some(index),
                Err(error) => {
                    // 保持旧索引，让已解析的 agent 继续可用；失败也记时间，别每个请求都打网络。
                    eprintln!("刷新 ACP Registry 失败: {error}");
                }
            }
            *self.last_index.lock().expect("索引时间锁被污染") = Some(Instant::now());
        }
        self.rebuild()
    }

    pub fn list(&self) -> Vec<AgentProvider> {
        self.current
            .lock()
            .expect("agents 锁被污染")
            .agents
            .iter()
            .map(|resolved| resolved.provider.clone())
            .collect()
    }

    pub fn agent_ids(&self) -> Vec<String> {
        self.list().into_iter().map(|agent| agent.agent_id).collect()
    }

    /// 取启动配置；解析失败（找不到可执行文件等）时明确报错，不静默降级。
    pub fn spec(&self, agent_id: &str) -> Result<AcpAgentSpec, String> {
        let resolved = self
            .current
            .lock()
            .expect("agents 锁被污染")
            .agents
            .iter()
            .find(|resolved| resolved.provider.agent_id == agent_id)
            .cloned()
            .ok_or_else(|| format!("未知 agent: {agent_id}"))?;
        let provider = &resolved.provider;
        if provider.status != AgentStatus::Ready {
            let reason = provider
                .status_detail
                .clone()
                .unwrap_or_else(|| status_label(provider.status).to_owned());
            return Err(format!("agent {agent_id} 不可用: {reason}"));
        }
        Ok(AcpAgentSpec::from_resolved(&resolved))
    }

    /// 查询能力：连上 agent 只做 initialize，不启动回合。
    pub async fn capabilities(&self, name: &str) -> Result<AcpProbeResult, String> {
        let spec = self.spec(name)?;
        probe_capabilities(&spec).await.map_err(|error| error.to_string())
    }

    /// 查一个或多个 agent 的会话列表。`agent_ids` 为空表示全部。
    pub async fn list_sessions(
        &self,
        agent_ids: &[String],
    ) -> Result<Vec<DiscoveredAgentSession>, String> {
        let all: Vec<ResolvedAgent> = {
            let current = self.current.lock().expect("agents 锁被污染");
            if agent_ids.is_empty() {
                current.agents.clone()
            } else {
                agent_ids
                    .iter()
                    .map(|agent_id| {
                        current
                            .agents
                            .iter()
                            .find(|resolved| &resolved.provider.agent_id == agent_id)
                            .cloned()
                            .ok_or_else(|| format!("未知 agent: {agent_id}"))
                    })
                    .collect::<Result<Vec<_>, _>>()?
            }
        };

        let mut all_sessions = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for resolved in all {
            let sessions = list_agent_sessions(&AcpAgentSpec::from_resolved(&resolved))
                .await
                .map_err(|error| format!("{}: {error}", resolved.provider.agent_id))?;
            for session in sessions {
                // 对齐 Zed：session_id 全局去重，第一个 agent 的版本胜出。
                if !seen.insert(session.id.clone()) {
                    continue;
                }
                all_sessions.push(DiscoveredAgentSession {
                    agent: resolved.provider.agent_id.clone(),
                    session,
                });
            }
        }
        Ok(all_sessions)
    }

    /// 把选择翻译成要导入的会话。只查被选中的 agent；
    /// selection 的 session_ids 为空 = 该 agent 全部；selections 为空 = 全部 agent。
    pub async fn resolve_import(
        &self,
        selections: &[ImportSelection],
    ) -> Result<Vec<DiscoveredAgentSession>, String> {
        let agent_ids: Vec<String> = if selections.is_empty() {
            self.agent_ids()
        } else {
            selections.iter().map(|selection| selection.agent.clone()).collect()
        };
        let available = self.list_sessions(&agent_ids).await?;

        if selections.is_empty() {
            return Ok(available);
        }

        let mut resolved = Vec::new();
        for selection in selections {
            for item in &available {
                if item.agent != selection.agent {
                    continue;
                }
                if selection.session_ids.is_empty()
                    || selection.session_ids.contains(&item.session.id)
                {
                    resolved.push(item.clone());
                }
            }
            // 明确报错，不静默跳过不存在的会话。
            for id in &selection.session_ids {
                if !available.iter().any(|item| {
                    item.agent == selection.agent && &item.session.id == id
                }) {
                    return Err(format!("agent {} 上没有会话 {id}", selection.agent));
                }
            }
        }
        // 多个 selection 可能指向同一会话（list_sessions 已按 id 去重）。
        Ok(resolved)
    }

    fn has_registry_instances(&self) -> bool {
        let is_registry = |instance: &AgentProviderInstanceSettings| {
            instance.enabled && instance.source == acp_types::AgentSource::Registry
        };
        self.configured
            .lock()
            .expect("agents 配置锁被污染")
            .iter()
            .chain(self.discovered.lock().expect("探测锁被污染").iter())
            .any(is_registry)
    }

    /// 用当前配置 + 探测 + 索引重算列表；内容没变就返回 `None`。
    ///
    /// 去重放在 server 侧（对齐 t3code 的 `changesWith`）：客户端因此不需要版本号，
    /// 「没变」这件事根本不会出现在 wire 上。
    fn rebuild(&self) -> Option<Vec<AgentProvider>> {
        let configured = self
            .configured
            .lock()
            .expect("agents 配置锁被污染")
            .clone();
        let discovered = self.discovered.lock().expect("探测锁被污染").clone();
        let index = self.index.lock().expect("registry 索引锁被污染");
        let agents = merge(&configured, &discovered, index.as_ref());

        let mut current = self.current.lock().expect("agents 锁被污染");
        if current.agents == agents {
            return None;
        }
        current.agents = agents;
        Some(
            current
                .agents
                .iter()
                .map(|resolved| resolved.provider.clone())
                .collect(),
        )
    }
}

#[cfg(test)]
impl AgentRegistry {
    /// 测试用：只装一个本地 agent，不读设置、不扫 PATH。
    pub(crate) fn for_tests(agent_id: &str, command: &str) -> Self {
        let instances = vec![AgentProviderInstanceSettings::custom(agent_id, command, Vec::new())];
        let agents = merge(&instances, &[], None);
        Self {
            configured: Mutex::new(instances),
            discovered: Mutex::new(Vec::new()),
            index: Mutex::new(None),
            current: Mutex::new(Current { agents }),
            last_probe: Mutex::new(None),
            last_index: Mutex::new(None),
            refresh_lock: tokio::sync::Mutex::new(()),
            settings_path: PathBuf::new(),
        }
    }
}

fn ttl_expired(last: &Mutex<Option<Instant>>, ttl: Duration) -> bool {
    match *last.lock().expect("时间锁被污染") {
        None => true,
        Some(at) => at.elapsed() >= ttl,
    }
}

/// 用户配置优先：同 id 或同一个可执行文件的探测结果不再重复上报。
///
/// 停用的配置只保留在磁盘里，不解析、不上报。
fn merge(
    configured: &[AgentProviderInstanceSettings],
    discovered: &[AgentProviderInstanceSettings],
    index: Option<&RegistryIndex>,
) -> Vec<ResolvedAgent> {
    let mut agents: Vec<ResolvedAgent> = configured
        .iter()
        .filter(|instance| instance.enabled)
        .map(|instance| resolve(instance, index))
        .collect();
    let mut agent_ids: HashSet<String> = agents
        .iter()
        .map(|resolved| resolved.provider.agent_id.clone())
        .collect();
    let mut executables: HashSet<String> = agents
        .iter()
        .filter(|resolved| !resolved.command.is_empty())
        .map(|resolved| resolved.command.clone())
        .collect();

    for instance in discovered {
        let mut resolved = resolve(instance, index);
        let agent_id = resolved.provider.agent_id.clone();
        if agent_ids.contains(&agent_id)
            || (!resolved.command.is_empty() && executables.contains(&resolved.command))
        {
            continue;
        }
        resolved.provider.discovered = true;
        agent_ids.insert(agent_id);
        if !resolved.command.is_empty() {
            executables.insert(resolved.command.clone());
        }
        agents.push(resolved);
    }
    agents
}

fn status_label(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Ready => "ready",
        AgentStatus::NotFound => "not_found",
        AgentStatus::MissingRunner => "missing_runner",
        AgentStatus::Unprepared => "unprepared",
    }
}

#[cfg(test)]
mod tests {
    use super::merge;
    use acp_types::AgentProviderInstanceSettings;

    /// 用户配置已经指定了同一个可执行文件：PATH 探测的重复条目不出现。
    #[test]
    fn discovered_duplicate_of_configured_is_hidden() {
        let configured = vec![AgentProviderInstanceSettings::custom("my-shell", "/bin/sh", vec![])];
        let discovered = vec![AgentProviderInstanceSettings::custom("sh", "/bin/sh", vec![])];
        let agents = merge(&configured, &discovered, None);
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].provider.agent_id, "my-shell");
        assert!(!agents[0].provider.discovered);
    }

    /// 同 id 也不同重复；探测到的条目带 discovered 标记。
    #[test]
    fn discovered_entries_are_marked() {
        let discovered = vec![AgentProviderInstanceSettings::custom("sh", "/bin/sh", vec![])];
        let agents = merge(&[], &discovered, None);
        assert_eq!(agents.len(), 1);
        assert!(agents[0].provider.discovered);
    }

    /// 自动发现的条目是 Registry 来源、带 registry agent_id，且按本地可执行文件启动
    /// （无需 registry 索引）。用于品牌图标与离线启动。
    #[test]
    fn discovered_registry_agent_launches_local_binary() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("opencode");
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut instance = AgentProviderInstanceSettings::custom(
            "opencode",
            script.to_string_lossy().into_owned(),
            vec!["acp".into()],
        );
        instance.source = acp_types::AgentSource::Registry;
        // 不传索引：自动发现的 registry agent 也必须能解析并启动。
        let agents = merge(&[], &[instance], None);
        assert_eq!(agents.len(), 1);
        assert!(agents[0].provider.discovered);
        assert_eq!(agents[0].provider.source, acp_types::AgentSource::Registry);
        assert_eq!(agents[0].provider.agent_id, "opencode");
        assert_eq!(agents[0].provider.status, acp_types::AgentStatus::Ready);
        assert_eq!(agents[0].command, script.to_string_lossy());
        assert_eq!(agents[0].args, ["acp"]);
    }

    /// 停用的配置不解析、不上报。
    #[test]
    fn disabled_configured_instances_are_skipped() {
        let mut instance = AgentProviderInstanceSettings::custom("sh", "/bin/sh", vec![]);
        instance.enabled = false;
        assert!(merge(&[instance], &[], None).is_empty());
    }
}
