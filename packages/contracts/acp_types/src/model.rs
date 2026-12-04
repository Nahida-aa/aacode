//! 模型相关的领域类型：线程选择、agent 声明的可选模型、当前 model select 快照。

use crate::SessionConfigValueIdV2;

/// 一次模型选择：agent（provider 实例）+ 模型 + 一并应用的其它 config 选项。
///
/// 命名对齐 t3code `ModelSelection { instanceId, model, options }`：我们的 `agent_id`
/// 就是它的 `instanceId`（见 [`crate::ThreadShell::agent_id`]）。它是**领域字段**，
/// 不是 config option 的投影——线程壳、建线程请求、设置里的默认模型都用这一份类型。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModelSelection {
    /// provider 实例 id（对外叫 agent_id，与 [`crate::ThreadShell::agent_id`] 一致）。
    pub agent_id: String,
    /// 模型 id（即 ACP `session/set_config_option` 的 value）。
    pub model: String,
    /// 同一次选择里要一起应用的其它 config 选项（思考等级等）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<crate::ConfigOptionChoice>,
}

impl ModelSelection {
    /// 只要模型本身的选择（不带其它 config 选项）。
    pub fn new(agent_id: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            agent_id: agent_id.into(),
            model: model.into(),
            options: Vec::new(),
        }
    }
}

/// agent 声明的一个可选模型（来自 config option category="model" 的 select）。
/// 只存协议给的事实，不推断、不伪造。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentModelInfo {
    /// 模型 ID（传给 set_config_option 的 value）。
    pub value: String,
    /// UI 显示名。
    pub name: String,
    /// ACP select option 的 description（agent 下发的模型说明）。
    pub description: Option<String>,
    /// ACP `_meta`：agent 附带的额外元数据，原样保留不解释。
    pub meta: Option<serde_json::Map<String, serde_json::Value>>,
}

/// category="model" 的 select：当前值 + 候选项（ACP `SessionConfigKind::Select` 同构）。
/// `current` 是 select 级属性，故不放进每个 `AgentModelInfo`。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModelSelect {
    /// ACP 原生 value id（schema v2 `SessionConfigValueId`），serde 透明为字符串。
    pub current_value: Option<SessionConfigValueIdV2>,
    pub options: Vec<AgentModelInfo>,
}

impl Default for ModelSelect {
    fn default() -> Self {
        Self {
            current_value: None,
            options: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_select_serializes_as_current_value_and_options() {
        let select = ModelSelect {
            current_value: Some("hy4std".into()),
            options: vec![AgentModelInfo {
                value: "hy4std".into(),
                name: "Hy4".into(),
                description: Some("标准模式".into()),
                meta: None,
            }],
        };
        let json = serde_json::to_value(&select).unwrap();
        assert_eq!(json["current_value"], "hy4std");
        assert!(json["options"].is_array());
        assert_eq!(json["options"][0]["value"], "hy4std");
        // current 不在项内（已上移到 select 级）。
        assert!(json["options"][0].get("current").is_none());
    }
}
