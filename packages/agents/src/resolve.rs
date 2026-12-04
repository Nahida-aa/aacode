//! 配置 → 可启动命令的解析。
//!
//! 解析失败不报错，而是给出带状态和原因的 descriptor：UI 需要能展示
//! 「哪个 agent 现在不可用、为什么」，而不是整张列表都失败。

use std::path::{Path, PathBuf};

use acp_types::{
    AgentProviderInstanceSettings, AgentDescriptor, AgentSource, AgentStatus, DistributionPreference,
};

use crate::config::{find_in_path, is_executable};
use crate::registry::{RegistryIndex, RegistryPackage};

/// registry 分发方式的选中结果（`auto` 解析之后）。
enum Choice<'a> {
    Binary,
    /// npx / uvx：用包管理器启动，`name` 是启动器。
    Runner {
        name: &'static str,
        package: &'a RegistryPackage,
    },
}

/// 解析一条配置；不可用时 `status != Ready`，`status_detail` 给原因。
pub fn resolve(config: &AgentProviderInstanceSettings, registry: Option<&RegistryIndex>) -> AgentDescriptor {
    let mut descriptor = AgentDescriptor {
        name: config.id.clone(),
        command: String::new(),
        args: Vec::new(),
        label: config.label.clone(),
        source: config.source,
        agent_id: config.agent_id.clone(),
        env: config.env.clone(),
        status: AgentStatus::Ready,
        status_detail: None,
        discovered: false,
    };
    let failure = match config.source {
        AgentSource::Custom => resolve_custom(&mut descriptor, config),
        AgentSource::Registry => resolve_registry(&mut descriptor, config, registry),
    };
    if let Some((status, detail)) = failure {
        descriptor.status = status;
        descriptor.status_detail = Some(detail);
    }
    descriptor
}

fn resolve_custom(
    descriptor: &mut AgentDescriptor,
    config: &AgentProviderInstanceSettings,
) -> Option<(AgentStatus, String)> {
    match executable(&config.command) {
        Some(path) => descriptor.command = path.to_string_lossy().into_owned(),
        None => {
            return Some((
                AgentStatus::NotFound,
                format!("找不到可执行文件 {}（不在 PATH 里）", config.command),
            ));
        }
    }
    descriptor.args = config.args.clone();
    None
}

fn resolve_registry(
    descriptor: &mut AgentDescriptor,
    config: &AgentProviderInstanceSettings,
    registry: Option<&RegistryIndex>,
) -> Option<(AgentStatus, String)> {
    // 已经装好的可执行文件（PATH 自动发现的 registry agent，或用户显式配了
    // `command`）：直接用本机可执行文件启动，不依赖 registry 索引与分发方式。
    // 这样自动发现的 agent 即使离线、索引没缓存也能启动。
    if !config.command.is_empty()
        && let Some(path) = executable(&config.command)
    {
        descriptor.command = path.to_string_lossy().into_owned();
        descriptor.args = config.args.clone();
        // 展示名尽量取 registry 的（索引可用时），否则留给调用方用 id。
        if descriptor.label.is_none()
            && let Some(agent) = registry.and_then(|index| index.find(&config.agent_id))
            && !agent.name.is_empty()
        {
            descriptor.label = Some(agent.name.clone());
        }
        return None;
    }

    let Some(index) = registry else {
        return Some((
            AgentStatus::NotFound,
            "ACP Registry 索引不可用（下载失败且没有缓存）".into(),
        ));
    };
    let Some(agent) = index.find(&config.agent_id) else {
        return Some((
            AgentStatus::NotFound,
            format!("ACP Registry 里没有 agent {}", config.agent_id),
        ));
    };
    // registry 的展示名比用户随手写的 id 更可信，仅在没配 label 时补上。
    if descriptor.label.is_none() && !agent.name.is_empty() {
        descriptor.label = Some(agent.name.clone());
    }

    let choice = match choose_distribution(config.distribution, agent) {
        Ok(choice) => choice,
        Err(detail) => return Some((AgentStatus::Unprepared, detail)),
    };

    match choice {
        // Windows 上 npx 是 .cmd 启动器，直接 spawn 会失败（t3code 同款限制）。
        Choice::Runner { name: "npx", .. } if cfg!(windows) => Some((
            AgentStatus::Unprepared,
            "Windows 不支持 npx 分发，请在配置里用 command 指定可执行文件".into(),
        )),
        Choice::Runner { name, package } => launch_package(descriptor, config, name, package),
        Choice::Binary => {
            // 不代下载归档：必须由用户用 command 指定本机可执行文件。
            if config.command.is_empty() {
                return Some((
                    AgentStatus::Unprepared,
                    "binary 分发需要手动安装，请在配置里用 command 指定可执行文件".into(),
                ));
            }
            match executable(&config.command) {
                Some(path) => {
                    descriptor.command = path.to_string_lossy().into_owned();
                    descriptor.args = config.args.clone();
                    None
                }
                None => Some((
                    AgentStatus::NotFound,
                    format!("找不到可执行文件 {}（不在 PATH 里）", config.command),
                )),
            }
        }
    }
}

/// `auto` 的优先顺序：npx → uvx → binary（aacode 不下载 binary，所以放最后）。
fn choose_distribution<'a>(
    preference: DistributionPreference,
    agent: &'a crate::registry::RegistryAgent,
) -> Result<Choice<'a>, String> {
    let npx = || {
        agent
            .distribution
            .npx
            .as_ref()
            .map(|package| Choice::Runner {
                name: "npx",
                package,
            })
    };
    let uvx = || {
        agent
            .distribution
            .uvx
            .as_ref()
            .map(|package| Choice::Runner {
                name: "uvx",
                package,
            })
    };
    let binary = || {
        agent
            .distribution
            .binary
            .as_ref()
            .map(|_| Choice::Binary)
    };
    let choice = match preference {
        DistributionPreference::Npx => npx(),
        DistributionPreference::Uvx => uvx(),
        DistributionPreference::Binary => binary(),
        DistributionPreference::Auto => npx().or_else(uvx).or_else(binary),
    };
    choice.ok_or_else(|| {
        let wanted = match preference {
            DistributionPreference::Npx => "npx",
            DistributionPreference::Uvx => "uvx",
            DistributionPreference::Binary => "binary",
            DistributionPreference::Auto => "任何",
        };
        format!("agent {} 没有{wanted}可用分发", agent.id)
    })
}

/// npx / uvx：命令是启动器，包名在前；`command` 配了就当可执行文件覆盖，
/// args / env 仍取 registry（对齐 t3code 的 commandPath 语义）。
fn launch_package(
    descriptor: &mut AgentDescriptor,
    config: &AgentProviderInstanceSettings,
    runner: &str,
    package: &RegistryPackage,
) -> Option<(AgentStatus, String)> {
    let Some(runner_path) = executable(runner) else {
        return Some((
            AgentStatus::MissingRunner,
            format!("PATH 里没有 {runner}，无法按 registry 分发启动"),
        ));
    };
    let mut args = vec![package.package.clone()];
    args.extend(package.args.iter().cloned());
    descriptor.args = args;
    descriptor.env = package.env.clone();
    descriptor.env.extend(config.env.clone());
    descriptor.command = runner_path.to_string_lossy().into_owned();

    if !config.command.is_empty() {
        match executable(&config.command) {
            Some(path) => descriptor.command = path.to_string_lossy().into_owned(),
            None => {
                return Some((
                    AgentStatus::NotFound,
                    format!("找不到可执行文件 {}（不在 PATH 里）", config.command),
                ));
            }
        }
    }
    None
}

/// 解析可执行文件：含路径分隔符按路径判断，否则查 PATH。
fn executable(command: &str) -> Option<PathBuf> {
    if command.trim().is_empty() {
        return None;
    }
    let path = Path::new(command);
    if path.components().count() > 1 {
        return (path.is_file() && is_executable(path)).then(|| path.to_path_buf());
    }
    find_in_path(command)
}

#[cfg(test)]
mod tests {
    use super::resolve;
    use acp_types::{AgentProviderInstanceSettings, AgentSource, AgentStatus, DistributionPreference};
    use std::collections::BTreeMap;

    fn registry_index() -> crate::registry::RegistryIndex {
        serde_json::from_str(
            r#"{
                "version": "1",
                "agents": [
                    {
                        "id": "devin",
                        "name": "Devin",
                        "distribution": {
                            "npx": { "package": "@devin/acp@0.1.0", "args": ["serve"], "env": { "A": "1" } }
                        }
                    },
                    {
                        "id": "uv-only",
                        "name": "UV",
                        "distribution": { "uvx": { "package": "uv-agent@1.0.0" } }
                    },
                    {
                        "id": "binary-only",
                        "name": "Bin",
                        "distribution": {
                            "binary": { "linux-x86_64": { "archive": "https://example.com/a.tgz", "cmd": "a" } }
                        }
                    }
                ]
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn custom_agent_outside_path_is_not_found() {
        let config = AgentProviderInstanceSettings::custom("ghost", "definitely-not-an-agent-xyz", vec![]);
        let descriptor = resolve(&config, None);
        assert_eq!(descriptor.status, AgentStatus::NotFound);
        assert!(descriptor.status_detail.is_some());
    }

    #[test]
    fn custom_agent_uses_absolute_path() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("my-agent");
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let config = AgentProviderInstanceSettings::custom("mine", script.to_string_lossy().into_owned(), vec!["acp".into()]);
        let descriptor = resolve(&config, None);
        assert_eq!(descriptor.status, AgentStatus::Ready);
        assert_eq!(descriptor.command, script.to_string_lossy());
        assert_eq!(descriptor.args, ["acp"]);
    }

    #[test]
    fn registry_agent_without_index_is_not_found() {
        let config = AgentProviderInstanceSettings {
            id: "devin".into(),
            source: AgentSource::Registry,
            agent_id: "devin".into(),
            ..AgentProviderInstanceSettings::default()
        };
        assert_eq!(resolve(&config, None).status, AgentStatus::NotFound);
    }

    #[test]
    fn registry_agent_with_unknown_id_is_not_found() {
        let index = registry_index();
        let config = AgentProviderInstanceSettings {
            id: "x".into(),
            source: AgentSource::Registry,
            agent_id: "missing".into(),
            ..AgentProviderInstanceSettings::default()
        };
        let descriptor = resolve(&config, Some(&index));
        assert_eq!(descriptor.status, AgentStatus::NotFound);
    }

    /// npx / uvx 分发：命令是启动器，包名在前，env 合并（配置优先）。
    #[test]
    fn registry_package_distribution_resolves_to_runner() {
        let index = registry_index();
        let config = AgentProviderInstanceSettings {
            id: "devin".into(),
            source: AgentSource::Registry,
            agent_id: "devin".into(),
            env: BTreeMap::from([("A".to_owned(), "2".to_owned())]),
            ..AgentProviderInstanceSettings::default()
        };
        let descriptor = resolve(&config, Some(&index));
        // 测试机没有 npx 时状态是 missing_runner，命令仍然是空的。
        if descriptor.status == AgentStatus::Ready {
            assert!(descriptor.command.ends_with("npx"));
            assert_eq!(descriptor.args[0], "@devin/acp@0.1.0");
            assert_eq!(descriptor.args[1], "serve");
            assert_eq!(descriptor.env.get("A").map(String::as_str), Some("2"));
        } else {
            assert_eq!(descriptor.status, AgentStatus::MissingRunner);
        }
        assert_eq!(descriptor.label.as_deref(), Some("Devin"));
    }

    /// binary 分发不代下载，没配 command 就是 unprepared。
    #[test]
    fn binary_distribution_without_command_is_unprepared() {
        let index = registry_index();
        let config = AgentProviderInstanceSettings {
            id: "bin".into(),
            source: AgentSource::Registry,
            agent_id: "binary-only".into(),
            distribution: DistributionPreference::Binary,
            ..AgentProviderInstanceSettings::default()
        };
        let descriptor = resolve(&config, Some(&index));
        assert_eq!(descriptor.status, AgentStatus::Unprepared);
    }
}
