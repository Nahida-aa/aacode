//! server 配置的多个 ACP agent。
//!
//! 每个 agent 是独立进程；会话可以选任意 agent 启动。
//! 严格 ACP：不按 agent 名写能力分支，能力只从 initialize 声明读。

use std::path::Path;

use acp_client::{
    AgentCapabilitiesSummary, AgentDescriptor, DiscoveredAgentSession, ImportSelection,
    list_agent_sessions, probe_capabilities,
};

pub struct AgentRegistry {
    agents: Vec<AgentDescriptor>,
}

impl AgentRegistry {
    /// `--agents FILE`：JSON 数组 `[{"name":"...","command":"...","args":[]}]`
    pub fn from_config_file(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("读取 agent 配置 {} 失败: {error}", path.display()))?;
        let agents: Vec<AgentDescriptor> = serde_json::from_str(&text)
            .map_err(|error| format!("解析 agent 配置失败: {error}"))?;
        if agents.is_empty() {
            return Err("agent 配置为空".into());
        }
        Self::validate(agents)
    }

    /// 命令行形式；没给命令时从 PATH 探测常见 ACP agent（agents.json 是可选覆盖）。
    pub fn from_command_args(args: Vec<String>) -> Result<Self, String> {
        if args.is_empty() {
            let discovered = Self::discover_local();
            if discovered.is_empty() {
                return Err("没有找到本机 ACP agent：请安装一个 ACP agent，或用 --agents / 命令行指定".into());
            }
            return Self::validate(discovered);
        }
        let command = args.first().cloned().unwrap_or_default();
        let name = Path::new(&command)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| command.clone());
        Self::validate(vec![AgentDescriptor {
            name,
            command,
            args: args.into_iter().skip(1).collect(),
        }])
    }

    /// 从 PATH 探测本机可用的 ACP agent。只登记启动命令，不按名字写任何协议分支。
    fn discover_local() -> Vec<AgentDescriptor> {
        // (可执行文件名, 启动 ACP 需要的子命令)。这只是启动配置，不是能力特判。
        const CANDIDATES: &[(&str, &[&str])] = &[
            ("opencode", &["acp"]),
            ("glm-acp-agent", &[]),
            ("codex-acp", &[]),
            ("claude-acp", &[]),
            ("gemini-acp", &[]),
            ("auggie", &["acp"]),
            ("pi-acp", &[]),
        ];
        let mut found = Vec::new();
        for (command, args) in CANDIDATES {
            if let Some(path) = find_in_path(command) {
                found.push(AgentDescriptor {
                    name: (*command).to_owned(),
                    command: path.to_string_lossy().into_owned(),
                    args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                });
            }
        }
        found
    }

    fn validate(agents: Vec<AgentDescriptor>) -> Result<Self, String> {
        let mut seen = std::collections::HashSet::new();
        for agent in &agents {
            if agent.name.is_empty() {
                return Err("agent name 不能为空".into());
            }
            if agent.command.is_empty() {
                return Err(format!("agent {} 的 command 不能为空", agent.name));
            }
            if !seen.insert(&agent.name) {
                return Err(format!("重复的 agent name: {}", agent.name));
            }
        }
        Ok(Self { agents })
    }

    pub fn list(&self) -> Vec<AgentDescriptor> {
        self.agents.clone()
    }

    pub fn names(&self) -> Vec<String> {
        self.agents.iter().map(|agent| agent.name.clone()).collect()
    }

    pub fn spec(&self, name: &str) -> Result<acp_client::AcpAgentSpec, String> {
        self.agents
            .iter()
            .find(|agent| agent.name == name)
            .map(AgentDescriptor::spec)
            .ok_or_else(|| format!("未知 agent: {name}"))
    }

    /// 查询能力：连上 agent 只做 initialize，不启动回合。
    pub async fn capabilities(&self, name: &str) -> Result<AgentCapabilitiesSummary, String> {
        let spec = self.spec(name)?;
        probe_capabilities(&spec).await.map_err(|error| error.to_string())
    }

    /// 查一个或多个 agent 的会话列表。names 为空表示全部。
    pub async fn list_sessions(
        &self,
        names: &[String],
    ) -> Result<Vec<DiscoveredAgentSession>, String> {
        let selected: Vec<&AgentDescriptor> = if names.is_empty() {
            self.agents.iter().collect()
        } else {
            names
                .iter()
                .map(|name| {
                    self.agents
                        .iter()
                        .find(|agent| &agent.name == name)
                        .ok_or_else(|| format!("未知 agent: {name}"))
                })
                .collect::<Result<Vec<_>, _>>()?
        };

        let mut all = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for agent in selected {
            let sessions = list_agent_sessions(&agent.spec())
                .await
                .map_err(|error| format!("{}: {error}", agent.name))?;
            for session in sessions {
                // 对齐 Zed：session_id 全局去重，第一个 agent 的版本胜出。
                if !seen.insert(session.id.clone()) {
                    continue;
                }
                all.push(DiscoveredAgentSession {
                    agent: agent.name.clone(),
                    session,
                });
            }
        }
        Ok(all)
    }

    /// 把选择翻译成要导入的会话。只查被选中的 agent；
    /// selection 的 session_ids 为空 = 该 agent 全部；selections 为空 = 全部 agent。
    pub async fn resolve_import(
        &self,
        selections: &[ImportSelection],
    ) -> Result<Vec<DiscoveredAgentSession>, String> {
        let names: Vec<String> = if selections.is_empty() {
            self.names()
        } else {
            selections.iter().map(|selection| selection.agent.clone()).collect()
        };
        let available = self.list_sessions(&names).await?;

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

}

fn find_in_path(name: &str) -> Option<std::path::PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(name);
        if candidate.is_file() && is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(unix)]
fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(path: &std::path::Path) -> bool {
    path.extension().is_some()
}
