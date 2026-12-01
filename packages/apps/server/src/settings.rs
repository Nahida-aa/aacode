//! server 侧的用户设置：`settings.jsonc` 里客户端需要看到的那一份。
//!
//! 只解析 [`ServerSettings`]（目前是按 agent 的默认模型）。它和
//! `aacode_agents` 读的 `agent_provider_instances` 是同一个文件、不同 section：
//! 那一份回答「怎么启动 agent」，这一份回答「用户选了什么」。
//!
//! 启动时读一次。运行时有写接口（或加文件监听）后再加 reload，沿 server 配置流
//! 推 [`aacode_contracts::ServerConfigItem::SettingsUpdated`]，不必新增事件种类。

use std::path::Path;

use aacode_contracts::{AgentDefault, ServerSettings};

/// 顶层 section 名（与 `agent_provider_instances` 并列）。
pub(crate) const SECTION: &str = "agent_default_models";

/// 读用户级设置文件；文件或 section 不存在 = 空设置（首次启动不是错误）。
pub(crate) fn load() -> Result<ServerSettings, String> {
    load_at(&aacode_util::settings_path())
}

fn load_at(path: &Path) -> Result<ServerSettings, String> {
    if !path.exists() {
        return Ok(ServerSettings::default());
    }
    let value = aacode_util::load_jsonc(path).map_err(|error| error.to_string())?;
    let Some(section) = value.get(SECTION) else {
        return Ok(ServerSettings::default());
    };
    // 用户写 `"agent_default_models": null` 等于「没写」。
    if section.is_null() {
        return Ok(ServerSettings::default());
    }
    let default_models: Vec<AgentDefault> = serde_json::from_value(section.clone())
        .map_err(|error| format!("解析 {} 的 {SECTION} 失败: {error}", path.display()))?;
    validate(&default_models)?;
    Ok(ServerSettings { default_models })
}

/// 配置合法性：agent / model 非空，且同一 agent 只能有一条
/// （否则「以第一条为准」会让另一条静默失效）。
fn validate(default_models: &[AgentDefault]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for default in default_models {
        if default.agent.trim().is_empty() {
            return Err(format!("{SECTION} 里有空的 agent"));
        }
        if default.model.trim().is_empty() {
            return Err(format!("{SECTION} 里 agent {} 的模型为空", default.agent));
        }
        if !seen.insert(default.agent.as_str()) {
            return Err(format!("{SECTION} 里 agent {} 重复", default.agent));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::load_at;
    use aacode_contracts::AgentDefault;

    fn temp_path() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.jsonc");
        (dir, path)
    }

    /// 文件不存在、或没有这个 section：空设置，不报错。
    #[test]
    fn missing_settings_is_empty() {
        let (_dir, path) = temp_path();
        assert!(load_at(&path).unwrap().default_models.is_empty());

        std::fs::write(&path, "{\n  // 主题\n  \"theme\": { \"mode\": \"dark\" }\n}\n").unwrap();
        assert!(load_at(&path).unwrap().default_models.is_empty());
    }

    /// section 形状与客户端下发的设置一致：`agent` / `model` / 可选 `options`。
    #[test]
    fn parses_default_models() {
        let (_dir, path) = temp_path();
        std::fs::write(
            &path,
            r#"{
              "agent_default_models": [
                { "agent": "opencode", "model": "gpt-5" },
                { "agent": "codex", "model": "o3", "options": [] }
              ]
            }"#,
        )
        .unwrap();
        let settings = load_at(&path).unwrap();
        assert_eq!(settings.default_model("opencode"), Some("gpt-5"));
        assert_eq!(settings.default_model("codex"), Some("o3"));
        assert_eq!(settings.default_model("claude"), None);
    }

    /// 空字段与重复 agent 都是配置错误，不静默挑一条。
    #[test]
    fn rejects_invalid_entries() {
        let (_dir, path) = temp_path();
        std::fs::write(
            &path,
            r#"{ "agent_default_models": [{ "agent": "", "model": "gpt-5" }] }"#,
        )
        .unwrap();
        assert!(load_at(&path).is_err());

        let duplicated = [
            AgentDefault {
                agent: "a".into(),
                model: "m".into(),
                options: Vec::new(),
            },
            AgentDefault {
                agent: "a".into(),
                model: "n".into(),
                options: Vec::new(),
            },
        ];
        assert!(super::validate(&duplicated).is_err());
    }
}
