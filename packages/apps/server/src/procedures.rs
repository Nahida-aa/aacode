//! fnrpc procedures — same-name functions for aacode.
//!
//! Server build: handler bodies run with `&ServerState` ctx.
//! Client build: wrappers delegate to the transport; ctx is excluded from the
//! signature (fNRPC macro emits cfg-exclusive wrappers).
//!
//! Migration starts with settings (3 methods). Other ClientMethod variants
//! remain on the old aacode_rpc dispatch path until migrated.

use aacode_contracts::{FavoriteModelsSetRequest, SettingsGetRequest, SettingsSetRequest};

use crate::state::ServerState;

/// 按顶层键读取 server 设置。
#[fnrpc::rpc]
pub async fn settings_get(
    ctx: &ServerState,
    request: SettingsGetRequest,
) -> Result<serde_json::Value, String> {
    let settings = ctx.settings.read().expect("settings 锁被污染");
    let mut result = serde_json::Map::new();
    if request.keys.is_empty() {
        result.insert(
            "agent_default_models".to_owned(),
            serde_json::to_value(&settings.default_models).unwrap_or_default(),
        );
        result.insert(
            "agent_favorite_models".to_owned(),
            serde_json::to_value(&settings.favorites).unwrap_or_default(),
        );
    } else {
        for key in request.keys {
            match key.as_str() {
                "agent_default_models" => {
                    result.insert(key, serde_json::to_value(&settings.default_models).unwrap_or_default());
                }
                "agent_favorite_models" => {
                    result.insert(key, serde_json::to_value(&settings.favorites).unwrap_or_default());
                }
                _ => {}
            }
        }
    }
Ok(serde_json::Value::Object(result))
}

/// 通用 server 设置 patch 写回。
#[fnrpc::rpc]
pub async fn settings_set(
    ctx: &ServerState,
    request: SettingsSetRequest,
) -> Result<(), String> {
    write_patch(ctx, &request.patch)
}

/// 收藏的快捷写回。
#[fnrpc::rpc]
pub async fn favorite_models_set(
    ctx: &ServerState,
    request: FavoriteModelsSetRequest,
) -> Result<(), String> {
    let patch = serde_json::json!({ "agent_favorite_models": request.favorites });
    write_patch(ctx, &patch)
}

fn write_patch(ctx: &ServerState, patch: &serde_json::Value) -> Result<(), String> {
    crate::settings::apply_patch(patch)?;
    if let Ok(fresh) = crate::settings::load()
        && let Ok(mut settings) = ctx.settings.write()
    {
        *settings = fresh;
    }
    crate::state::publish_settings(ctx);
    Ok(())
}

/// Build the fnrpc router for this crate's procedures.
/// Inventory auto-registers every `#[rpc]` in this crate; one router per app.
pub(crate) fn router() -> fnrpc::router::RpcRouter<ServerState> {
    fnrpc::router!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use aacode_contracts::SettingsGetRequest;

    #[test]
    fn router_contains_settings_procedures() {
        let r = router();
        let keys: Vec<&str> = r.procedures().iter().map(|p| p.key).collect();
        assert!(keys.contains(&"settings_get"), "procedures: {keys:?}");
        assert!(keys.contains(&"settings_set"), "procedures: {keys:?}");
        assert!(keys.contains(&"favorite_models_set"), "procedures: {keys:?}");
    }
}
