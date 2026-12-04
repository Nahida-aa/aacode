//! `settings.jsonc` 的 `agent_provider_instances` 段：定位、读写与校验。
//!
//! 用户级设置文件是唯一来源：CLI / GUI 都不再传 `--agents`，改配置走协议
//! `AgentProviderInstancesSet`（server 校验后写回该段并热生效）。
//! 段名与 provider 设置并列，注释和其它设置由文本补丁原样保留。

use std::path::{Path, PathBuf};

use acp_types::{AgentProviderInstanceSettings, AgentSource};

/// 设置文件里的顶层段名。
pub const SECTION: &str = "agent_provider_instances";

/// PATH 里常见 ACP agent：`(可执行文件, 启动参数, ACP Registry agent id)`。
///
/// 三个字段都是启动/展示配置，不是能力特判。第三个字段让自动发现的 agent
/// 直接带上 registry 身份（显示真实品牌图标）；命令名和 registry id 不一致时
/// 以这里为准（如 `gemini-acp` → registry 的 `gemini`）。
const CANDIDATES: &[(&str, &[&str], &str)] = &[
    ("opencode", &["acp"], "opencode"),
    ("glm-acp-agent", &[], "glm-acp-agent"),
    ("codex-acp", &[], "codex-acp"),
    ("claude-acp", &[], "claude-acp"),
    ("gemini-acp", &[], "gemini"),
    ("auggie", &["acp"], "auggie"),
    ("pi-acp", &[], "pi-acp"),
    ("codebuddy-code", &["--acp"], "codebuddy-code"),
];

/// 设置文件路径：`$AACODE_SETTINGS`，否则 `{config_dir}/aacode/settings.jsonc`。
///
/// 和桌面端、CLI 读的是同一份文件（定位逻辑在 `aacode_util`）。
pub fn settings_path() -> PathBuf {
    aacode_util::settings_path()
}

/// 读 `agent_provider_instances`；文件或段不存在返回空列表（server 不依赖 agent 存在，
/// 对齐 t3code 的空状态）。
pub fn load_instances(path: &Path) -> Result<Vec<AgentProviderInstanceSettings>, String> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let value = aacode_util::load_jsonc(path).map_err(|error| error.to_string())?;
    let Some(section) = value.get(SECTION) else {
        return Ok(Vec::new());
    };
    // 用户写 `"agent_provider_instances": null` 等于「没写」。
    if section.is_null() {
        return Ok(Vec::new());
    }
    let instances: Vec<AgentProviderInstanceSettings> = serde_json::from_value(section.clone())
        .map_err(|error| format!("解析 {} 的 {SECTION} 失败: {error}", path.display()))?;
    validate_instances(&instances)?;
    Ok(instances)
}

/// 写回 `agent_provider_instances`（保留注释与其它设置）。
///
/// 文件不存在时新建一份最小设置；`env` 里可能带 API key，新文件用 0600。
pub fn save_instances(path: &Path, instances: &[AgentProviderInstanceSettings]) -> Result<(), String> {
    if !path.exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建 {} 失败: {error}", parent.display()))?;
        }
        std::fs::write(path, "// aacode 用户设置（与内置默认值深合并）。\n{\n}\n")
            .map_err(|error| format!("写入 {} 失败: {error}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
    }
    let value = serde_json::to_value(instances)
        .map_err(|error| format!("序列化 {SECTION} 失败: {error}"))?;
    aacode_util::set_json_value(path, SECTION, &value).map_err(|error| error.to_string())
}

/// 配置合法性：id 唯一非空；custom 必须有 command，registry 必须有 agent_id。
///
/// 已停用（`enabled = false`）的条目也要合法：它的配置会被保留下来。
pub fn validate_instances(instances: &[AgentProviderInstanceSettings]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for instance in instances {
        if instance.id.trim().is_empty() {
            return Err("agent id 不能为空".into());
        }
        if !seen.insert(instance.id.as_str()) {
            return Err(format!("重复的 agent id: {}", instance.id));
        }
        match instance.source {
            AgentSource::Custom => {
                if instance.command.trim().is_empty() {
                    return Err(format!("agent {} 缺少 command", instance.id));
                }
            }
            AgentSource::Registry => {
                if instance.agent_id.trim().is_empty() {
                    return Err(format!("agent {} 缺少 agent_id", instance.id));
                }
            }
        }
    }
    Ok(())
}

/// 从 PATH 探测本机已有的 ACP agent；设置里没有 `agent_provider_instances` 时用它兜底。
///
/// 能被自动发现的只有 registry 里登记过的 agent（`CANDIDATES` 全是），所以探测
/// 出来的条目就是 `Registry` 来源：`agent_id` 填 registry id，`command` 填找到的
/// 本地可执行文件。它按本机已装的可执行文件启动，不需要走 npx/uvx 分发。
pub fn discover_local() -> Vec<AgentProviderInstanceSettings> {
    let mut found = Vec::new();
    for (command, args, registry_id) in CANDIDATES {
        if let Some(path) = find_in_path(command) {
            found.push(AgentProviderInstanceSettings {
                id: (*command).to_owned(),
                command: path.to_string_lossy().into_owned(),
                args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                source: AgentSource::Registry,
                agent_id: (*registry_id).to_owned(),
                ..AgentProviderInstanceSettings::default()
            });
        }
    }
    found
}

pub fn find_in_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(name);
        // PATH 里可能有网络盘：每个候选只 stat 一次，别把探测做成 N 次往返。
        let Ok(meta) = std::fs::metadata(&candidate) else {
            continue;
        };
        if meta.is_file() && is_executable_meta(&candidate, &meta) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(unix)]
pub(crate) fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| is_executable_meta(path, &meta))
        .unwrap_or(false)
}

#[cfg(unix)]
fn is_executable_meta(_path: &Path, meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
pub(crate) fn is_executable(path: &Path) -> bool {
    path.extension().is_some()
}

#[cfg(not(unix))]
fn is_executable_meta(path: &Path, _meta: &std::fs::Metadata) -> bool {
    path.extension().is_some()
}

#[cfg(test)]
mod tests {
    use super::{load_instances, save_instances, validate_instances};
    use acp_types::{AgentProviderInstanceSettings, AgentSource};

    fn temp_path() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.jsonc");
        (dir, path)
    }

    /// 只有注释和别的设置：没有段就是空列表，不报错。
    #[test]
    fn missing_section_is_empty() {
        let (_dir, path) = temp_path();
        std::fs::write(&path, "{\n  // 主题\n  \"theme\": { \"mode\": \"dark\" }\n}\n").unwrap();
        assert!(load_instances(&path).unwrap().is_empty());
    }

    /// 文件不存在也当作空列表。
    #[test]
    fn missing_file_is_empty() {
        let (_dir, path) = temp_path();
        assert!(load_instances(&path).unwrap().is_empty());
    }

    /// 写回后能读回来，且注释与其它设置原样保留；重复保存不会重复插入。
    #[test]
    fn instances_roundtrip_keeps_comments() {
        let (_dir, path) = temp_path();
        std::fs::write(&path, "{\n  // 主题\n  \"theme\": { \"mode\": \"dark\" }\n}\n").unwrap();
        let instances = vec![
            AgentProviderInstanceSettings::custom("opencode", "opencode", vec!["acp".into()]),
            serde_json::from_str(r#"{"id":"devin","source":"registry","agent_id":"devin"}"#)
                .unwrap(),
        ];
        save_instances(&path, &instances).unwrap();
        assert_eq!(load_instances(&path).unwrap(), instances);

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("// 主题"), "{text}");

        save_instances(&path, &instances).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches("agent_provider_instances").count(), 1, "{text}");
        assert_eq!(load_instances(&path).unwrap(), instances);
    }

    /// 旧写法只有 id / command / args，必须仍然可读，并按 custom 处理。
    #[test]
    fn legacy_entry_defaults_to_custom_and_enabled() {
        let (_dir, path) = temp_path();
        std::fs::write(
            &path,
            r#"{ "agent_provider_instances": [{"id":"opencode","command":"opencode","args":["acp"]}] }"#,
        )
        .unwrap();
        let instances = load_instances(&path).unwrap();
        assert_eq!(instances.len(), 1);
        assert_eq!(instances[0].source, AgentSource::Custom);
        assert!(instances[0].enabled);
        assert_eq!(instances[0].args, ["acp"]);
    }

    /// registry 条目只认 agent_id，不要求 command。
    #[test]
    fn registry_entry_needs_only_agent_id() {
        let instances: Vec<AgentProviderInstanceSettings> = serde_json::from_str(
            r#"[{"id":"devin","source":"registry","agent_id":"devin"}]"#,
        )
        .unwrap();
        validate_instances(&instances).unwrap();
        assert_eq!(instances[0].source, AgentSource::Registry);
        assert_eq!(instances[0].agent_id, "devin");
    }

    #[test]
    fn invalid_entries_are_rejected() {
        let empty_command = AgentProviderInstanceSettings {
            id: "x".into(),
            ..AgentProviderInstanceSettings::default()
        };
        assert!(validate_instances(&[empty_command]).is_err());
        let missing_id = AgentProviderInstanceSettings {
            id: "x".into(),
            source: AgentSource::Registry,
            ..AgentProviderInstanceSettings::default()
        };
        assert!(validate_instances(&[missing_id]).is_err());
        let duplicated = vec![
            AgentProviderInstanceSettings::custom("a", "a", vec![]),
            AgentProviderInstanceSettings::custom("a", "b", vec![]),
        ];
        assert!(validate_instances(&duplicated).is_err());
    }
}
