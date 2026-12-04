//! ACP session config options 的协议级投影。
//!
//! 模型不是独立概念，而是 `category: "model"` + `type: "select"` 的 option。
//! 同一套类型也能表达 ThoughtLevel / Mode / Speed 等 agent 声明的选项。

use agent_client_protocol_schema::v2 as acp;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConfigOptionValue {
    pub value: String,
    pub name: String,
    pub description: Option<String>,
    /// ACP `_meta`：agent 附带的额外元数据，原样保留不解释。
    pub meta: Option<serde_json::Map<String, serde_json::Value>>,
    /// 来自 grouped options 的组名；平铺列表为 None。
    pub group: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConfigOptionKind {
    Select {
        current_value: Option<String>,
        options: Vec<ConfigOptionValue>,
    },
    Boolean {
        current_value: bool,
    },
    /// 未来协议扩展：保留原始名字，UI 可以安全忽略。
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConfigOption {
    pub config_id: String,
    pub name: String,
    pub description: Option<String>,
    /// "model" / "thought_level" / "mode" / "speed" / "other"。
    pub category: String,
    pub kind: ConfigOptionKind,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConfigOptionChoice {
    pub config_id: String,
    pub value: ConfigOptionValueChoice,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConfigOptionValueChoice {
    Id { value: String },
    Boolean { value: bool },
}

fn category_name(category: &Option<acp::SessionConfigOptionCategory>) -> String {
    match category {
        Some(acp::SessionConfigOptionCategory::Model) => "model".into(),
        Some(acp::SessionConfigOptionCategory::Mode) => "mode".into(),
        Some(acp::SessionConfigOptionCategory::ModelConfig) => "model_config".into(),
        Some(acp::SessionConfigOptionCategory::ThoughtLevel) => "thought_level".into(),
        // Speed 在部分 schema crate 版本里仍是 feature-gated 的 UNSTABLE 变体，
        // 线上值落到 Other("speed")；保留原始名字让 UI 能识别它。
        Some(acp::SessionConfigOptionCategory::Other(name)) => name.clone(),
        Some(_) => "other".into(),
        None => "other".into(),
    }
}

impl From<&acp::SessionConfigOption> for ConfigOption {
    fn from(option: &acp::SessionConfigOption) -> Self {
        use acp::SessionConfigKind;

        let kind = match &option.kind {
            SessionConfigKind::Select(select) => {
                let mut options = Vec::new();
                match &select.options {
                    acp::SessionConfigSelectOptions::Ungrouped(items) => {
                        for item in items {
                            options.push(ConfigOptionValue {
                                value: item.value.to_string(),
                                name: item.name.clone(),
                                description: item.description.clone(),
                                meta: item.meta.clone(),
                                group: None,
                            });
                        }
                    }
                    acp::SessionConfigSelectOptions::Grouped(groups) => {
                        for group in groups {
                            for item in &group.options {
                                options.push(ConfigOptionValue {
                                    value: item.value.to_string(),
                                    name: item.name.clone(),
                                    description: item.description.clone(),
                                    meta: item.meta.clone(),
                                    group: Some(group.name.clone()),
                                });
                            }
                        }
                    }
                    _ => {}
                }
                ConfigOptionKind::Select {
                    current_value: Some(select.current_value.to_string()),
                    options,
                }
            }
            SessionConfigKind::Boolean(boolean) => ConfigOptionKind::Boolean {
                current_value: boolean.current_value,
            },
            other => {
                let _ = other;
                ConfigOptionKind::Other
            }
        };
        Self {
            config_id: option.config_id.to_string(),
            name: option.name.clone(),
            description: option.description.clone(),
            category: category_name(&option.category),
            kind,
        }
    }
}

pub fn from_v2(options: &[acp::SessionConfigOption]) -> Vec<ConfigOption> {
    options.iter().map(ConfigOption::from).collect()
}

/// v1 的 config options 投影。v1 用 `id` 而非 `config_id`，category 是 Option。
pub fn from_v1(options: &[agent_client_protocol_schema::v1::SessionConfigOption]) -> Vec<ConfigOption> {
    use agent_client_protocol_schema::v1 as acp_v1;
    options
        .iter()
        .map(|option| {
            let kind = match &option.kind {
                acp_v1::SessionConfigKind::Select(select) => {
                    let mut values = Vec::new();
                    match &select.options {
                        acp_v1::SessionConfigSelectOptions::Ungrouped(items) => {
                            for item in items {
                                values.push(ConfigOptionValue {
                                    value: item.value.to_string(),
                                    name: item.name.clone(),
                                    description: item.description.clone(),
                                    meta: item.meta.clone(),
                                    group: None,
                                });
                            }
                        }
                        acp_v1::SessionConfigSelectOptions::Grouped(groups) => {
                            for group in groups {
                                for item in &group.options {
                                    values.push(ConfigOptionValue {
                                        value: item.value.to_string(),
                                        name: item.name.clone(),
                                        description: item.description.clone(),
                                        meta: item.meta.clone(),
                                        group: Some(group.name.clone()),
                                    });
                                }
                            }
                        }
                        _ => {}
                    }
                    ConfigOptionKind::Select {
                        current_value: Some(select.current_value.to_string()),
                        options: values,
                    }
                }
                acp_v1::SessionConfigKind::Boolean(boolean) => ConfigOptionKind::Boolean {
                    current_value: boolean.current_value,
                },
                _ => ConfigOptionKind::Other,
            };
            ConfigOption {
                config_id: option.id.to_string(),
                name: option.name.clone(),
                description: option.description.clone(),
                category: match &option.category {
                    Some(acp_v1::SessionConfigOptionCategory::Model) => "model".into(),
                    Some(acp_v1::SessionConfigOptionCategory::Mode) => "mode".into(),
                    Some(acp_v1::SessionConfigOptionCategory::ModelConfig) => "model_config".into(),
                    Some(acp_v1::SessionConfigOptionCategory::ThoughtLevel) => "thought_level".into(),
                    // Other("speed") 保留原名（schema 里 Speed 变体 feature-gated）。
                    Some(acp_v1::SessionConfigOptionCategory::Other(name)) => name.clone(),
                    None => "other".into(),
                    _ => "other".into(),
                },
                kind,
            }
        })
        .collect()
}
