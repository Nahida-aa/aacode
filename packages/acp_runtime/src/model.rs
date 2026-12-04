//! 模型选择在 ACP 会话上的落地（对齐 t3code 的 `runtimeModel` / `configureSession`）。
//!
//! 模型不是独立协议消息：它是 `category: "model"` 的 select config option。
//! 这里只放「怎么找、怎么校验、怎么翻译成 config 选择」的纯逻辑；真正调用
//! `session/set_config_option` 的部分在 `session_loop`（需要活会话）。

use acp_types::{
    ConfigOption, ConfigOptionChoice, ConfigOptionKind, ConfigOptionValueChoice, ModelSelection,
};

/// 模型选择的失败（对齐 t3code `AcpModelSelectionError`：JSON-RPC -32602 invalid params）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpModelSelectionError {
    /// agent 没有提供 `category == "model"` 的 select。
    ModelConfigMissing,
    /// 值不在该 select 的可选列表里。
    ModelNotAvailable { model: String },
    /// 选择里带了 agent 没有声明的 config option。
    UnknownOption { config_id: String },
    /// agent 拒绝 `session/set_config_option`。
    Rejected { config_id: String, detail: String },
}

impl std::fmt::Display for AcpModelSelectionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ModelConfigMissing => {
                write!(formatter, "该 agent 没有提供模型选项（category=model 的 select）")
            }
            Self::ModelNotAvailable { model } => {
                write!(formatter, "模型 {model} 不在该 agent 的可选列表里")
            }
            Self::UnknownOption { config_id } => {
                write!(formatter, "该 agent 没有 config option {config_id}")
            }
            Self::Rejected { config_id, detail } => {
                write!(formatter, "agent 拒绝设置 {config_id}: {detail}")
            }
        }
    }
}

impl std::error::Error for AcpModelSelectionError {}

/// 找模型 config option：`category == "model"` 的 select。
///
/// 对齐 t3code `findModelConfigOption`：config id 由 agent 决定，只能按 category 找。
pub fn find_model_config_option(options: &[ConfigOption]) -> Option<&ConfigOption> {
    options
        .iter()
        .find(|option| option.category == "model" && matches!(option.kind, ConfigOptionKind::Select { .. }))
}

/// 校验选择：模型 option 存在、值在可选列表里，其它 options 必须由 agent 声明。
///
/// 对齐 t3code `validateModelSelection`：无效选择属于调用方参数错误，应在写线程
/// 状态之前挡住（server 映射成 `InvalidParams`）。
pub fn validate_model_selection(
    options: &[ConfigOption],
    selection: &ModelSelection,
) -> Result<(), AcpModelSelectionError> {
    model_selection_choices(options, selection).map(|_| ())
}

/// 把选择翻译成一组 config 选择（模型 + 其它 options）。
pub fn model_selection_choices(
    options: &[ConfigOption],
    selection: &ModelSelection,
) -> Result<Vec<ConfigOptionChoice>, AcpModelSelectionError> {
    let model_option = find_model_config_option(options)
        .ok_or(AcpModelSelectionError::ModelConfigMissing)?;
    let ConfigOptionKind::Select { options: available, .. } = &model_option.kind else {
        return Err(AcpModelSelectionError::ModelConfigMissing);
    };
    if !available.iter().any(|choice| choice.value == selection.model) {
        return Err(AcpModelSelectionError::ModelNotAvailable {
            model: selection.model.clone(),
        });
    }
    let mut choices = vec![ConfigOptionChoice {
        config_id: model_option.config_id.clone(),
        value: ConfigOptionValueChoice::Id {
            value: selection.model.clone(),
        },
    }];
    for choice in &selection.options {
        let option = options
            .iter()
            .find(|option| option.config_id == choice.config_id)
            .ok_or_else(|| AcpModelSelectionError::UnknownOption {
                config_id: choice.config_id.clone(),
            })?;
        // 值类型必须与 option 的 kind 一致，否则就是调用方拼错了。
        match (&option.kind, &choice.value) {
            (ConfigOptionKind::Select { .. }, ConfigOptionValueChoice::Id { .. })
            | (ConfigOptionKind::Boolean { .. }, ConfigOptionValueChoice::Boolean { .. }) => {}
            _ => {
                return Err(AcpModelSelectionError::Rejected {
                    config_id: choice.config_id.clone(),
                    detail: "选择的值类型与 option 不符".to_owned(),
                });
            }
        }
        choices.push(choice.clone());
    }
    Ok(choices)
}

/// 只保留与当前值不同的选择（对齐 t3code `resendCurrentValue = false`）。
pub fn pending_choices(
    options: &[ConfigOption],
    choices: Vec<ConfigOptionChoice>,
) -> Vec<ConfigOptionChoice> {
    choices
        .into_iter()
        .filter(|choice| {
            let Some(option) = options
                .iter()
                .find(|option| option.config_id == choice.config_id)
            else {
                return true;
            };
            let current = match (&option.kind, &choice.value) {
                (ConfigOptionKind::Select { current_value, .. }, ConfigOptionValueChoice::Id { value }) => {
                    current_value.as_deref() != Some(value.as_str())
                }
                (ConfigOptionKind::Boolean { current_value }, ConfigOptionValueChoice::Boolean { value }) => {
                    current_value != value
                }
                _ => true,
            };
            current
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use acp_types::ConfigOptionValue;

    fn model_option(current: &str) -> ConfigOption {
        ConfigOption {
            config_id: "model".to_owned(),
            name: "Model".to_owned(),
            description: None,
            category: "model".to_owned(),
            kind: ConfigOptionKind::Select {
                current_value: Some(current.to_owned()),
                options: vec![
                    ConfigOptionValue {
                        value: "a".to_owned(),
                        name: "A".to_owned(),
                        description: None,
                        meta: None,
                        group: None,
                    },
                    ConfigOptionValue {
                        value: "b".to_owned(),
                        name: "B".to_owned(),
                        description: None,
                        meta: None,
                        group: None,
                    },
                ],
            },
        }
    }

    /// 按 category 找，不靠 config id 猜。
    #[test]
    fn finds_model_option_by_category() {
        let mut option = model_option("a");
        option.config_id = "agent-chosen-id".to_owned();
        let options = vec![option];
        assert_eq!(
            find_model_config_option(&options).map(|option| option.config_id.as_str()),
            Some("agent-chosen-id")
        );
    }

    /// 模型不在列表里 = 参数错误。
    #[test]
    fn rejects_model_outside_catalog() {
        let options = vec![model_option("a")];
        let error = validate_model_selection(&options, &ModelSelection::new("agent", "zzz"))
            .expect_err("不在列表里应拒绝");
        assert_eq!(
            error,
            AcpModelSelectionError::ModelNotAvailable {
                model: "zzz".to_owned()
            }
        );
    }

    /// 只写与当前值不同的项：当前值不重发。
    #[test]
    fn skips_unchanged_values() {
        let options = vec![model_option("a")];
        let choices = model_selection_choices(&options, &ModelSelection::new("agent", "a"))
            .expect("选择有效");
        assert!(pending_choices(&options, choices).is_empty());
        let choices = model_selection_choices(&options, &ModelSelection::new("agent", "b"))
            .expect("选择有效");
        assert_eq!(pending_choices(&options, choices).len(), 1);
    }
}
