//! 设置解析与写拦截（对齐 t3code `usePrimarySettings` / `usePrimarySettingsAvailable`）。
//!
//! t3code 的判据不是按设备类型，而是**部署形态 + 有无可写环境**：
//! `can_write = !is_hosted_static_app() || has_primary_or_connected_environment()`
//! （[useSettings.ts:584](/home/aa/repos/ade_ls/learn_ls/t3code/apps/web/src/hooks/useSettings.ts:584)）。
//!
//! aacode 里：
//! - native（desktop / 原生 mobile）：非 hosted，永远可写
//! - web 静态站：`is_hosted = true`；未配对时拦截，配对后有 environment_id 则放行
//!
//! 读：`{...client, ...server}`（server 覆盖同名键，对齐 t3code `mergeEnvironmentSettings`；
//! A 阶段不建 favorites 本地镜像，见计划）。

use serde_json::Value;

/// 调用方传入的环境可用性（不绑定具体 ConnectionState，避免 state crate 依赖 connection）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvironmentAvailability {
    /// 原生客户端（desktop / 原生 mobile）：非 hosted，server 设置可写。
    Native,
    /// 浏览器静态站：hosted。`has_connected_environment` = 是否已配对拿到 environment_id。
    Hosted { has_connected_environment: bool },
}

impl EnvironmentAvailability {
    /// 是否允许写 server 权威设置（判据对齐 t3code）。
    pub fn can_write_server_settings(self) -> bool {
        match self {
            Self::Native => true,
            Self::Hosted {
                has_connected_environment,
            } => has_connected_environment,
        }
    }
}

/// server 设置不可写时的错误（对齐 t3code `PRIMARY_SETTINGS_UNAVAILABLE_MESSAGE`）。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsWriteError {
    #[error("此设置保存在 server 上，当前客户端未连接到环境；请在桌面端修改或先配对")]
    Unavailable,
}

/// 把 client 与 server 设置合并成有效设置（server 覆盖同名键）。
///
/// 输入是两份 JSON 对象；非对象的顶层值按空对象处理。
pub fn merge_settings(client: &Value, server: &Value) -> Value {
    let mut merged = match client {
        Value::Object(map) => map.clone(),
        _ => serde_json::Map::new(),
    };
    if let Value::Object(server_map) = server {
        for (key, value) in server_map {
            merged.insert(key.clone(), value.clone());
        }
    }
    Value::Object(merged)
}

/// server 权威的顶层键（与 server `settings::SERVER_KEYS` 对应）。
/// 对齐 t3code `SERVER_SETTINGS_KEYS = Struct.keys(ServerSettings.fields)`。
pub const SERVER_SETTINGS_KEYS: &[&str] = &["agent_default_models", "agent_favorite_models"];

/// 把 patch 拆成 server / client 两份（对齐 t3code `splitPatch`，useSettings.ts:271）。
/// 边界判据是"谁执行/谁拥有"：只有 server 进程消费的键归 server。
pub fn split_patch(patch: &Value) -> (Value, Value) {
    let mut server = serde_json::Map::new();
    let mut client = serde_json::Map::new();
    if let Value::Object(object) = patch {
        for (key, value) in object {
            if SERVER_SETTINGS_KEYS.contains(&key.as_str()) {
                server.insert(key.clone(), value.clone());
            } else {
                client.insert(key.clone(), value.clone());
            }
        }
    }
    (Value::Object(server), Value::Object(client))
}

/// 检查 server patch 在 hosted 无环境时是否被拦截。
///
/// 返回 `Err(Unavailable)` 表示应拦截（调用方弹 toast，不静默失败）；
/// client patch 永远放行（存本地 LocalApi）。
pub fn guard_server_settings_patch(
    availability: EnvironmentAvailability,
    server_patch: &Value,
) -> Result<(), SettingsWriteError> {
    if server_patch.as_object().is_none_or(|object| object.is_empty()) {
        return Ok(());
    }
    if availability.can_write_server_settings() {
        Ok(())
    } else {
        Err(SettingsWriteError::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn can_write_three_cases() {
        assert!(EnvironmentAvailability::Native.can_write_server_settings());
        assert!(EnvironmentAvailability::Hosted {
            has_connected_environment: true
        }
        .can_write_server_settings());
        assert!(!EnvironmentAvailability::Hosted {
            has_connected_environment: false
        }
        .can_write_server_settings());
    }

    #[test]
    fn merge_server_overrides_client() {
        let client = serde_json::json!({"theme": "dark", "proxy": "http://p"});
        let server = serde_json::json!({"theme": "light", "favorites": []});
        let merged = merge_settings(&client, &server);
        assert_eq!(merged["theme"], "light"); // server 赢
        assert_eq!(merged["proxy"], "http://p"); // client 独有键保留
        assert_eq!(merged["favorites"], serde_json::json!([]));
    }

    #[test]
    fn hosted_without_environment_blocks_server_patch() {
        let patch = serde_json::json!({"agent_favorite_models": []});
        let result = guard_server_settings_patch(
            EnvironmentAvailability::Hosted {
                has_connected_environment: false,
            },
            &patch,
        );
        assert_eq!(result, Err(SettingsWriteError::Unavailable));

        // 配对后放行。
        assert!(guard_server_settings_patch(
            EnvironmentAvailability::Hosted {
                has_connected_environment: true,
            },
            &patch,
        )
        .is_ok());

        // native 放行。
        assert!(guard_server_settings_patch(EnvironmentAvailability::Native, &patch).is_ok());

        // 空 patch（纯 client 写）永远放行。
        assert!(guard_server_settings_patch(
            EnvironmentAvailability::Hosted {
                has_connected_environment: false,
            },
            &serde_json::json!({}),
        )
        .is_ok());
    }
    #[test]
    fn split_patch_routes_by_owner() {
        let patch = serde_json::json!({
            "agent_favorite_models": [],
            "theme": {"mode": "dark"},
            "proxy": "http://p"
        });
        let (server, client) = split_patch(&patch);
        assert_eq!(server["agent_favorite_models"], serde_json::json!([]));
        assert!(server.get("theme").is_none());
        assert_eq!(client["theme"], serde_json::json!({"mode": "dark"}));
        assert_eq!(client["proxy"], "http://p");
    }

}
