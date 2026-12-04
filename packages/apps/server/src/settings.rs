//! server 侧的用户设置：`settings.jsonc` 里客户端需要看到的那一份。
//!
//! 解析 [`ServerSettings`]：按 agent 的默认模型 + 收藏的模型。它和
//! `aacode_agents` 读的 `agent_provider_instances` 是同一个文件、不同 section：
//! 那一份回答「怎么启动 agent」，这一份回答「用户选了什么」。
//!
//! 启动时读一次；收藏有写接口（[`save_favorites`]），写成功后沿 server 配置流
//! 推 [`aacode_contracts::ServerConfigItem::SettingsUpdated`]，不必新增事件种类。

use std::path::Path;

use aacode_contracts::{ModelSelection, FavoriteModel, ServerSettings};

/// 默认模型所在的顶层 section 名（与 `agent_provider_instances` 并列）。
pub(crate) const SECTION: &str = "agent_default_models";

/// 收藏模型所在的顶层 section 名。与默认模型分开：两者改动的来源不同，
/// 分开写回时不会互相覆盖（JSONC 文本补丁按顶层键替换）。
pub(crate) const FAVORITES_SECTION: &str = "agent_favorite_models";

/// 读用户级设置文件；文件或 section 不存在 = 空设置（首次启动不是错误）。
pub(crate) fn load() -> Result<ServerSettings, String> {
    load_at(&aacode_util::settings_path())
}

fn load_at(path: &Path) -> Result<ServerSettings, String> {
    if !path.exists() {
        return Ok(ServerSettings::default());
    }
    let value = aacode_util::load_jsonc(path).map_err(|error| error.to_string())?;
    let default_models: Vec<ModelSelection> = read_section(&value, path, SECTION)?;
    validate(&default_models)?;
    let favorites: Vec<FavoriteModel> = read_section(&value, path, FAVORITES_SECTION)?;
    validate_favorites(&favorites)?;
    Ok(ServerSettings {
        default_models,
        favorites,
    })
}

/// 读一个顶层数组 section；不存在 / 为 `null`（用户写了等于「没写」）都返回空。
fn read_section<T: serde::de::DeserializeOwned>(
    value: &serde_json::Value,
    path: &Path,
    section: &str,
) -> Result<Vec<T>, String> {
    let Some(raw) = value.get(section) else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    serde_json::from_value(raw.clone())
        .map_err(|error| format!("解析 {} 的 {section} 失败: {error}", path.display()))
}

/// server 权威的顶层 section 键（只允许这些键通过通用 `SettingsSet` 写入）。
pub(crate) const SERVER_KEYS: &[&str] = &[SECTION, FAVORITES_SECTION];

/// 通用 patch 写回：只接受 server 权威键，按顶层键做文本补丁保留注释。
/// `null` 值表示删除该 section（回落默认）。
pub(crate) fn apply_patch(patch: &serde_json::Value) -> Result<(), String> {
    apply_patch_at(&aacode_util::settings_path(), patch)
}

fn apply_patch_at(path: &Path, patch: &serde_json::Value) -> Result<(), String> {
    let object = patch
        .as_object()
        .ok_or_else(|| "settings patch 必须是 JSON 对象".to_owned())?;
    for (key, value) in object {
        if !SERVER_KEYS.contains(&key.as_str()) {
            return Err(format!("设置键 {key} 不属于 server，客户端应本地保存"));
        }
        // 校验：写回前先按类型解析，防止把非法结构写进 settings.jsonc。
        if key == SECTION && !value.is_null() {
            let parsed: Vec<ModelSelection> = serde_json::from_value(value.clone())
                .map_err(|error| format!("{SECTION} 格式错误: {error}"))?;
            validate(&parsed)?;
        }
        if key == FAVORITES_SECTION && !value.is_null() {
            let parsed: Vec<FavoriteModel> = serde_json::from_value(value.clone())
                .map_err(|error| format!("{FAVORITES_SECTION} 格式错误: {error}"))?;
            validate_favorites(&parsed)?;
        }
    }
    if !path.exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建 {} 失败: {error}", parent.display()))?;
        }
        std::fs::write(&path, "// aacode 用户设置（与内置默认值深合并）。\n{\n}\n")
            .map_err(|error| error.to_string())?;
    }
    for (key, value) in object {
        aacode_util::set_json_value(&path, key, value).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// 写回收藏（保留注释与其它设置）。
pub(crate) fn save_favorites(favorites: &[FavoriteModel]) -> Result<(), String> {
    save_favorites_at(&aacode_util::settings_path(), favorites)
}

fn save_favorites_at(path: &Path, favorites: &[FavoriteModel]) -> Result<(), String> {
    validate_favorites(favorites)?;
    if !path.exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建 {} 失败: {error}", parent.display()))?;
        }
        std::fs::write(path, "// aacode 用户设置（与内置默认值深合并）。\n{\n}\n")
            .map_err(|error| format!("写入 {} 失败: {error}", path.display()))?;
    }
    let value = serde_json::to_value(favorites)
        .map_err(|error| format!("序列化 {FAVORITES_SECTION} 失败: {error}"))?;
    aacode_util::set_json_value(path, FAVORITES_SECTION, &value)
        .map_err(|error| error.to_string())
}

/// 配置合法性：agent / model 非空，且同一 agent 只能有一条
/// （否则「以第一条为准」会让另一条静默失效）。
fn validate(default_models: &[ModelSelection]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for default in default_models {
        if default.agent_id.trim().is_empty() {
            return Err(format!("{SECTION} 里有空的 agent"));
        }
        if default.model.trim().is_empty() {
            return Err(format!("{SECTION} 里 agent {} 的模型为空", default.agent_id));
        }
        if !seen.insert(default.agent_id.as_str()) {
            return Err(format!("{SECTION} 里 agent {} 重复", default.agent_id));
        }
    }
    Ok(())
}

/// 收藏的合法性：agent / model 非空、同一条不重复。
fn validate_favorites(favorites: &[FavoriteModel]) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for favorite in favorites {
        if favorite.agent.trim().is_empty() {
            return Err(format!("{FAVORITES_SECTION} 里有空的 agent"));
        }
        if favorite.model.trim().is_empty() {
            return Err(format!(
                "{FAVORITES_SECTION} 里 agent {} 的模型为空",
                favorite.agent
            ));
        }
        if !seen.insert((favorite.agent.as_str(), favorite.model.as_str())) {
            return Err(format!(
                "{FAVORITES_SECTION} 里 agent {} 的模型 {} 重复",
                favorite.agent, favorite.model
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{apply_patch_at, load_at, save_favorites_at};
    use aacode_contracts::{ModelSelection, FavoriteModel};

    fn temp_path() -> (tempfile::TempDir, std::path::PathBuf) {
        // AGENTS.md：不用系统 /tmp（tmpfs 占物理内存），在仓库根 tmp/ 下建临时目录。
        let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tmp");
        std::fs::create_dir_all(&base).unwrap();
        let dir = tempfile::Builder::new()
            .prefix("aacode-settings-test-")
            .tempdir_in(&base)
            .unwrap();
        let path = dir.path().join("settings.jsonc");
        (dir, path)
    }

    fn favorite(agent: &str, model: &str) -> FavoriteModel {
        FavoriteModel {
            agent: agent.into(),
            model: model.into(),
        }
    }

    /// 文件不存在、或没有这个 section：空设置，不报错。
    #[test]
    fn missing_settings_is_empty() {
        let (_dir, path) = temp_path();
        assert!(load_at(&path).unwrap().default_models.is_empty());

        std::fs::write(&path, "{\n  // 主题\n  \"theme\": { \"mode\": \"dark\" }\n}\n").unwrap();
        assert!(load_at(&path).unwrap().default_models.is_empty());
        assert!(load_at(&path).unwrap().favorites.is_empty());
    }

    /// section 形状与客户端下发的设置一致：`agent` / `model` / 可选 `options`。
    #[test]
    fn parses_default_models() {
        let (_dir, path) = temp_path();
        std::fs::write(
            &path,
            r#"{
              "agent_default_models": [
                { "agent_id": "opencode", "model": "gpt-5" },
                { "agent_id": "codex", "model": "o3", "options": [] }
              ],
              "agent_favorite_models": [
                { "agent": "opencode", "model": "gpt-5" },
                { "agent": "codex", "model": "o3" }
              ]
            }"#,
        )
        .unwrap();
        let settings = load_at(&path).unwrap();
        assert_eq!(settings.default_model("opencode"), Some("gpt-5"));
        assert_eq!(settings.default_model("codex"), Some("o3"));
        assert_eq!(settings.default_model("claude"), None);
        assert_eq!(settings.favorites.len(), 2);
        assert!(settings.is_favorite("codex", "o3"));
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
            ModelSelection {
                agent_id: "a".into(),
                model: "m".into(),
                options: Vec::new(),
            },
            ModelSelection {
                agent_id: "a".into(),
                model: "n".into(),
                options: Vec::new(),
            },
        ];
        assert!(super::validate(&duplicated).is_err());
    }

    /// 收藏写回：只替换自己的 section，注释与默认模型原样保留。
    #[test]
    fn saves_favorites_and_keeps_other_settings() {
        let (_dir, path) = temp_path();
        std::fs::write(
            &path,
            "{\n  // agent 列表\n  \"agent_default_models\": [\n    { \"agent_id\": \"codex\", \"model\": \"o3\" }\n  ],\n  \"proxy\": \"\"\n}\n",
        )
        .unwrap();
        save_favorites_at(
            &path,
            &[favorite("codex", "o3"), favorite("opencode", "gpt-5")],
        )
        .unwrap();

        let settings = load_at(&path).unwrap();
        assert_eq!(settings.default_model("codex"), Some("o3"));
        assert_eq!(settings.favorites.len(), 2);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("// agent 列表"), "{text}");
        assert!(text.contains("\"proxy\""), "{text}");
    }

    /// 收藏里空字段 / 重复项都是错误，不静默丢弃。
    #[test]
    fn rejects_invalid_favorites() {
        assert!(super::validate_favorites(&[favorite("", "m")]).is_err());
        assert!(super::validate_favorites(&[favorite("a", "")]).is_err());
        assert!(super::validate_favorites(&[favorite("a", "m"), favorite("a", "m")]).is_err());
        assert!(super::validate_favorites(&[favorite("a", "m"), favorite("b", "m")]).is_ok());
    }
    #[test]
    fn apply_patch_writes_server_keys_and_rejects_client_keys() {
        let (_dir, path) = temp_path();
        let patch = serde_json::json!({
            "agent_default_models": [{ "agent_id": "codex", "model": "o3" }],
            "agent_favorite_models": [{ "agent": "codex", "model": "o3" }]
        });
        apply_patch_at(&path, &patch).unwrap();
        let settings = load_at(&path).unwrap();
        assert_eq!(settings.default_model("codex"), Some("o3"));
        assert!(settings.is_favorite("codex", "o3"));

        // client 键必须被拒绝（应存本地 client-settings.json）。
        let bad = serde_json::json!({ "theme": { "mode": "dark" } });
        let error = apply_patch_at(&path, &bad).unwrap_err();
        assert!(error.contains("不属于 server"), "{error}");
    }

}
