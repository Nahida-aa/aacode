//! Elicitation：agent 向客户端请求结构化输入。
//!
//! 领域类型与协议 schema 解耦；UI 只看这里。当前支持 v2 的 Form / Url 两种模式。

use std::sync::Arc;

use agent_client_protocol::v2::schema as v2;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// 一个表单字段（从 JSON Schema 属性翻译来）。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Field {
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub kind: FieldKind,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum FieldKind {
    Text { default: Option<String> },
    Enum { values: Vec<String> },
    Integer,
    Number,
    Boolean,
    MultiSelect { values: Vec<String> },
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ElicitationMode {
    Form { message: String, fields: Vec<Field> },
    Url { message: String, url: String },
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ElicitationPrompt {
    pub mode: ElicitationMode,
}

impl ElicitationPrompt {
    pub fn from_v2(request: &v2::CreateElicitationRequest) -> Self {
        use v2::ElicitationMode as Mode;
        let mode = match &request.mode {
            Mode::Form(form) => {
                let required = form.requested_schema.required.clone().unwrap_or_default();
                let fields = form
                    .requested_schema
                    .properties
                    .iter()
                    .map(|(name, property)| Field {
                        name: name.clone(),
                        title: property_title(property).map(str::to_owned),
                        description: property_description(property).map(str::to_owned),
                        kind: field_kind(property),
                        required: required.contains(name),
                    })
                    .collect();
                ElicitationMode::Form {
                    message: request.message.clone(),
                    fields,
                }
            }
            Mode::Url(url) => ElicitationMode::Url {
                message: request.message.clone(),
                url: url.url.clone(),
            },
            _ => ElicitationMode::Form {
                message: request.message.clone(),
                fields: Vec::new(),
            },
        };
        Self { mode }
    }
}

fn property_title(property: &v2::ElicitationPropertySchema) -> Option<&str> {
    use v2::ElicitationPropertySchema as P;
    match property {
        P::String(schema) => schema.title.as_deref(),
        P::Number(schema) => schema.title.as_deref(),
        P::Integer(schema) => schema.title.as_deref(),
        P::Boolean(schema) => schema.title.as_deref(),
        P::Array(schema) => schema.title.as_deref(),
        _ => None,
    }
}

fn property_description(property: &v2::ElicitationPropertySchema) -> Option<&str> {
    use v2::ElicitationPropertySchema as P;
    match property {
        P::String(schema) => schema.description.as_deref(),
        P::Number(schema) => schema.description.as_deref(),
        P::Integer(schema) => schema.description.as_deref(),
        P::Boolean(schema) => schema.description.as_deref(),
        P::Array(schema) => schema.description.as_deref(),
        _ => None,
    }
}

fn field_kind(property: &v2::ElicitationPropertySchema) -> FieldKind {
    use v2::ElicitationPropertySchema as P;
    match property {
        P::String(schema) => {
            if let Some(values) = &schema.enum_values {
                FieldKind::Enum { values: values.clone() }
            } else if let Some(values) = &schema.one_of {
                FieldKind::Enum {
                    values: values.iter().map(|option| option.value.clone()).collect(),
                }
            } else {
                FieldKind::Text { default: schema.default.clone() }
            }
        }
        P::Integer(_) => FieldKind::Integer,
        P::Number(_) => FieldKind::Number,
        P::Boolean(_) => FieldKind::Boolean,
        P::Array(schema) => FieldKind::MultiSelect {
            values: multi_select_values(&schema.items),
        },
        _ => FieldKind::Unsupported,
    }
}

fn multi_select_values(items: &v2::MultiSelectItems) -> Vec<String> {
    match items {
        v2::MultiSelectItems::String(items) => items.values.clone(),
        v2::MultiSelectItems::Titled(items) => {
            items.options.iter().map(|option| option.value.clone()).collect()
        }
        _ => Vec::new(),
    }
}

/// 用户的选择。`Accept` 里的 content 按字段名索引。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ElicitationDecision {
    Accept(Vec<(String, v2::ElicitationContentValue)>),
    Decline,
    Cancel,
}

impl ElicitationDecision {
    pub fn into_response(self) -> v2::CreateElicitationResponse {
        use v2::{ElicitationAcceptAction, ElicitationAction};
        let action = match self {
            Self::Accept(content) => {
                let content: indexmap::IndexMap<_, _> = content.into_iter().collect();
                ElicitationAction::Accept(ElicitationAcceptAction::new().content(content))
            }
            Self::Decline => ElicitationAction::Decline,
            Self::Cancel => ElicitationAction::Cancel,
        };
        v2::CreateElicitationResponse::new(action)
    }
}

/// 交互通道：调用方消费 prompt_rx 展示表单，回送 decision_tx。
#[derive(Debug)]
pub struct ElicitationChannels {
    pub prompt_rx: UnboundedReceiver<ElicitationPrompt>,
    pub decision_tx: UnboundedSender<ElicitationDecision>,
}

pub fn elicitation_channels() -> (ElicitationChannels, ElicitationClient) {
    let (prompt_tx, prompt_rx) = unbounded_channel();
    let (decision_tx, decision_rx) = unbounded_channel();
    (
        ElicitationChannels { prompt_rx, decision_tx },
        ElicitationClient {
            prompt_tx,
            decision_rx: Arc::new(tokio::sync::Mutex::new(decision_rx)),
        },
    )
}

#[derive(Debug, Clone)]
pub struct ElicitationClient {
    pub(crate) prompt_tx: UnboundedSender<ElicitationPrompt>,
    pub(crate) decision_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<ElicitationDecision>>>,
}

impl ElicitationPrompt {
    pub fn from_v1(request: &agent_client_protocol::v1::schema::CreateElicitationRequest) -> Self {
        use agent_client_protocol::v1::schema as acp_v1;
        let mode = match &request.mode {
            acp_v1::ElicitationMode::Form(form) => {
                let required = form.requested_schema.required.clone().unwrap_or_default();
                let fields = form.requested_schema.properties.iter().map(|(name, prop)| {
                    use acp_v1::ElicitationPropertySchema as P;
                    let (title, description, kind) = match prop {
                        P::String(s) => (
                            s.title.clone(),
                            s.description.clone(),
                            if let Some(values) = &s.enum_values {
                                FieldKind::Enum { values: values.clone() }
                            } else {
                                FieldKind::Text { default: s.default.clone() }
                            },
                        ),
                        P::Number(_) => (None, None, FieldKind::Number),
                        P::Integer(_) => (None, None, FieldKind::Integer),
                        P::Boolean(_) => (None, None, FieldKind::Boolean),
                        _ => (None, None, FieldKind::Unsupported),
                    };
                    Field {
                        name: name.clone(),
                        title,
                        description,
                        kind,
                        required: required.contains(name),
                    }
                }).collect();
                ElicitationMode::Form { message: request.message.clone(), fields }
            }
            acp_v1::ElicitationMode::Url(url) => ElicitationMode::Url {
                message: request.message.clone(),
                url: url.url.clone(),
            },
            _ => ElicitationMode::Form { message: request.message.clone(), fields: Vec::new() },
        };
        Self { mode }
    }
}

impl ElicitationDecision {
    pub fn into_v1_response(self) -> agent_client_protocol::v1::schema::CreateElicitationResponse {
        use agent_client_protocol::v1::schema as acp_v1;
        let action = match self {
            Self::Accept(content) => {
                let map: std::collections::BTreeMap<_, _> = content.into_iter()
                    .map(|(name, value)| (name, from_v2_value(value)))
                    .collect();
                acp_v1::ElicitationAction::Accept(acp_v1::ElicitationAcceptAction::new().content(map))
            }
            Self::Decline => acp_v1::ElicitationAction::Decline,
            Self::Cancel => acp_v1::ElicitationAction::Cancel,
        };
        acp_v1::CreateElicitationResponse::new(action)
    }
}

fn from_v2_value(value: v2::ElicitationContentValue) -> agent_client_protocol::v1::schema::ElicitationContentValue {
    use agent_client_protocol::v1::schema as acp_v1;
    match value {
        v2::ElicitationContentValue::String(s) => acp_v1::ElicitationContentValue::String(s),
        v2::ElicitationContentValue::Integer(i) => acp_v1::ElicitationContentValue::Integer(i),
        v2::ElicitationContentValue::Number(n) => acp_v1::ElicitationContentValue::Number(n),
        v2::ElicitationContentValue::Boolean(b) => acp_v1::ElicitationContentValue::Boolean(b),
        v2::ElicitationContentValue::StringArray(a) => acp_v1::ElicitationContentValue::StringArray(a),
        v2::ElicitationContentValue::Other(v) => acp_v1::ElicitationContentValue::String(v.to_string()),
        _ => acp_v1::ElicitationContentValue::String(String::new()),
    }
}
