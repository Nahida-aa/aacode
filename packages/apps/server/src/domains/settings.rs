//! server 设置：按顶层键读取、通用 patch 写回、收藏的快捷写回。

use aacode_contracts::{FavoriteModelsSetRequest, SettingsGetRequest, SettingsSetRequest};
use aacode_rpc::errors::{Never, RejectedError};
use aacode_rpc::method::{FavoriteModelsSet, SettingsGet, SettingsSet};

use super::{Ctx, Handler};
use crate::state::publish_settings;

impl Handler for SettingsGet {
    async fn handle(
        ctx: &Ctx<'_>,
        request: SettingsGetRequest,
    ) -> Result<serde_json::Value, Never> {
        let settings = ctx.state.settings.read().expect("settings 锁被污染");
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
                        result.insert(
                            key,
                            serde_json::to_value(&settings.default_models).unwrap_or_default(),
                        );
                    }
                    "agent_favorite_models" => {
                        result.insert(
                            key,
                            serde_json::to_value(&settings.favorites).unwrap_or_default(),
                        );
                    }
                    _ => {} // 未知键不返回（client 键不归 server）
                }
            }
        }
        Ok(serde_json::Value::Object(result))
    }
}

impl Handler for SettingsSet {
    async fn handle(ctx: &Ctx<'_>, request: SettingsSetRequest) -> Result<(), RejectedError> {
        // 通用 server 设置 patch：只接受 server 权威键，写盘成功后整份广播。
        write_patch(ctx, &request.patch)
    }
}

impl Handler for FavoriteModelsSet {
    async fn handle(
        ctx: &Ctx<'_>,
        request: FavoriteModelsSetRequest,
    ) -> Result<(), RejectedError> {
        // 快捷方法：转发到通用 patch 的写回逻辑（校验 + 写盘 + 广播一致）。
        let patch = serde_json::json!({ "agent_favorite_models": request.favorites });
        write_patch(ctx, &patch)
    }
}

/// 写盘成功后把新设置换进内存并整份广播；失败时 store 给的理由原样带出。
fn write_patch(ctx: &Ctx<'_>, patch: &serde_json::Value) -> Result<(), RejectedError> {
    crate::settings::apply_patch(patch).map_err(RejectedError::new)?;
    if let Ok(fresh) = crate::settings::load()
        && let Ok(mut settings) = ctx.state.settings.write()
    {
        *settings = fresh;
    }
    publish_settings(ctx.state);
    Ok(())
}
