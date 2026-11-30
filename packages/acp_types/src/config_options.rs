//! ACP session config options 的协议级投影。
//!
//! 模型不是独立概念，而是 `category: "model"` + `type: "select"` 的 option。
//! 同一套类型也能表达 ThoughtLevel / Mode / Speed 等 agent 声明的选项。

use agent_client_protocol::v2::schema as acp;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConfigOptionValue {
    pub value: String,
    pub name: String,
    pub description: Option<String>,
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
        Some(acp::SessionConfigOptionCategory::Other(name)) => format!("other:{name}"),
        Some(_) => "other".into(),
        None => "other".into(),
        _ => "other".into(),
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
