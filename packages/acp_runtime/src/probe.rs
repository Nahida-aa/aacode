//! 能力探测：连上 agent 只做 initialize，读出它声明的能力后断开。

use std::sync::{Arc, Mutex};

use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v2::ConnectionTo as V2ConnectionTo;
use agent_client_protocol::{Client, UntypedMessage, schema};

use acp_types::{
    NewSessionResponse, AcpProbeResult, AcpInitializeResponse, AgentModelInfo, ModelSelect,
    ConfigOption, config_options_from_v1, config_options_from_v2,
};

use crate::session::{SessionError, is_v1_only};
use crate::spawn::{AcpAgentSpec, SpawnedAgent};

/// 从一组 config options 里分离出 model select 与其余 options。
/// 其余 options（如 thought_level）属于"当前模型"，按当前模型 id 归档。
fn split_options(options: Vec<ConfigOption>) -> (Option<(String, Vec<acp_types::ConfigOptionValue>, Option<String>)>, Vec<ConfigOption>) {
    let mut model = None;
    let mut rest = Vec::new();
    for option in options {
        if option.category == "model" && model.is_none() {
            if let acp_types::ConfigOptionKind::Select { options, current_value } = option.kind {
                model = Some((option.config_id, options, current_value));
            }
        } else {
            rest.push(option);
        }
    }
    (model, rest)
}

/// 连上 agent 只做 initialize，读出它声明的能力后断开。
pub async fn probe_capabilities(spec: &AcpAgentSpec) -> Result<AcpProbeResult, SessionError> {
    match probe_v2(spec).await {
        Ok(result) => Ok(result),
        Err(error) if is_v1_only(&error) => probe_v1(spec).await,
        Err(error) => Err(error),
    }
}

async fn probe_v2(spec: &AcpAgentSpec) -> Result<AcpProbeResult, SessionError> {
    use agent_client_protocol::v2::schema as acp_v2;

    let agent = SpawnedAgent::spawn(spec).map_err(|error| SessionError::Spawn(error.to_string()))?;
    let commands: Arc<Mutex<Vec<agent_client_protocol::v2::schema::AvailableCommand>>> =
        Arc::new(Mutex::new(Vec::new()));
    let commands_for_handler = Arc::clone(&commands);
    Client
        .v2()
        .name("aacode-acp-client")
        .on_receive_notification(
            async move |notification: agent_client_protocol::v2::schema::UpdateSessionNotification,
                        _connection: V2ConnectionTo<agent_client_protocol::Agent>| {
                if let agent_client_protocol::v2::schema::SessionUpdate::AvailableCommandsUpdate(update) = notification.update {
                    if let Ok(mut collected) = commands_for_handler.lock() {
                        *collected = update.available_commands;
                    }
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .connect_with(agent.transport, async move |connection: V2ConnectionTo<agent_client_protocol::Agent>| {
            let init = connection.send_request(acp_v2::InitializeRequest::new(
                schema::ProtocolVersion::V2,
                acp_v2::Implementation::new("aacode-acp-client", env!("CARGO_PKG_VERSION")),
            )).block_task().await?;
            let mut result = AcpProbeResult {
                initialize_response: AcpInitializeResponse::V2(init.clone()),
                ..Default::default()
            };
            if init.capabilities.session.is_some() {
                // v2 baseline: session/new, list, resume, close, prompt, cancel, update.
                // 能力位统一由 initialize_response 上的 helper 读取，不再维护布尔投影。

                // 开一个临时 session 读模型目录：configOptions 里 category="model" 的 select。
                // 这是模型列表的唯一协议来源（initialize 不声明模型）。
                if let Ok(cwd) = std::env::current_dir() {
                    if let Ok(setup) = connection.build_session(&cwd).start_session().block_task().await {
                        // session/new 响应原文：另发一次 raw 请求，保留 agent 私有扩展字段。
                        if let Ok(request) = UntypedMessage::new(
                            "session/new",
                            serde_json::json!({ "cwd": cwd.to_string_lossy(), "mcpServers": [] }),
                        ) {
                            if let Ok(raw) = connection.send_request(request).block_task().await {
                                if let Ok(parsed) = serde_json::from_value::<NewSessionResponse>(raw.clone()) {
                                    result.new_session_response = parsed;
                                }
                                // 清理 raw 探测 session。
                                if let Some(sid) = raw.get("sessionId").and_then(|v| v.as_str()) {
                                    let sid = sid.to_owned();
                                    if result.initialize_response.capabilities().session().delete() {
                                        let _ = connection
                                            .send_request(acp_v2::DeleteSessionRequest::new(sid))
                                            .block_task().await;
                                    } else {
                                        let _ = connection
                                            .send_request(acp_v2::CloseSessionRequest::new(sid))
                                            .block_task().await;
                                    }
                                }
                            }
                        }
                        let options = config_options_from_v2(&setup.response.config_options);
                        let (model_option, other_options) = split_options(options);
                        if let Some((config_id, choices, current_value)) = model_option {
                            let current = current_value.clone();
                            let options: Vec<AgentModelInfo> = choices.iter().map(|item| AgentModelInfo {
                                value: item.value.clone(),
                                name: item.name.clone(),
                                description: item.description.clone(),
                                meta: item.meta.clone(),
                            }).collect();
                            result.models = ModelSelect {
                                current_value: current
                                    .clone()
                                    .map(acp_types::SessionConfigValueIdV2::new),
                                options,
                            };
                            result.models_discovered_from_select = true;
                            // 初始 options 属于当前模型。
                            if let Some(current_id) = &current {
                                result.model_options.insert(current_id.clone(), other_options);
                            }
                            // 逐模型切换读取专属 options（响应自带完整 options，无需通知）。
                            let sid = setup.session.session_id().clone();
                            if let Some(original) = current {
                                const MAX_MODELS: usize = 24;
                                for model in result.models.options.iter().take(MAX_MODELS) {
                                    if model.value == original {
                                        continue;
                                    }
                                    if let Ok(response) = connection
                                        .send_request(acp_v2::SetSessionConfigOptionRequest::new(
                                            sid.clone(),
                                            config_id.clone(),
                                            model.value.as_str(),
                                        ))
                                        .block_task().await
                                    {
                                        let projected = config_options_from_v2(&response.config_options);
                                        let other: Vec<ConfigOption> = projected
                                            .into_iter()
                                            .filter(|option| option.category != "model")
                                            .collect();
                                        result.model_options.insert(model.value.clone(), other);
                                    }
                                }
                                // 恢复原模型。
                                let _ = connection
                                    .send_request(acp_v2::SetSessionConfigOptionRequest::new(
                                        sid.clone(),
                                        config_id,
                                        original.as_str(),
                                    ))
                                    .block_task().await;
                            }
                        }
                        // 清理探测 session：优先 delete（若声明），否则 close（只释放不删）。
                        let sid = setup.session.session_id().clone();
                        if result.initialize_response.capabilities().session().delete() {
                            let _ = connection
                                .send_request(acp_v2::DeleteSessionRequest::new(sid))
                                .block_task().await;
                        } else {
                            let _ = connection
                                .send_request(acp_v2::CloseSessionRequest::new(sid))
                                .block_task().await;
                        }

                    }
                }
            }
            if let Ok(collected) = commands.lock() {
                result.available_commands = collected.clone();
            }
            Ok(result)
        })
        .await
        .map_err(SessionError::from)
}

/// 从 v1 config options 中提取 category="model" 的 select 选项。
fn models_from_v1(
    options: &[agent_client_protocol::v1::schema::SessionConfigOption],
) -> (Vec<AgentModelInfo>, Option<String>) {
    use agent_client_protocol::v1::schema as acp_v1;
    for option in options {
        let is_model = matches!(
            option.category,
            Some(acp_v1::SessionConfigOptionCategory::Model)
        );
        if !is_model {
            continue;
        }
        if let acp_v1::SessionConfigKind::Select(select) = &option.kind {
            let current = select.current_value.to_string();
            let items: Vec<&acp_v1::SessionConfigSelectOption> = match &select.options {
                acp_v1::SessionConfigSelectOptions::Ungrouped(items) => items.iter().collect(),
                acp_v1::SessionConfigSelectOptions::Grouped(groups) => {
                    groups.iter().flat_map(|group| group.options.iter()).collect()
                }
                _ => Vec::new(),
            };
            let models = items
                .into_iter()
                .map(|item| AgentModelInfo {
                    value: item.value.to_string(),
                    name: item.name.clone(),
                    description: item.description.clone(),
                    meta: item.meta.clone(),
                })
                .collect();
            return (models, Some(current));
        }
    }
    (Vec::new(), None)
}

/// v1 agent：initialize 后读顶层 loadSession 与 sessionCapabilities 子能力；
/// 再开一个临时 session 读模型目录。
async fn probe_v1(spec: &AcpAgentSpec) -> Result<AcpProbeResult, SessionError> {
    use agent_client_protocol::v1::schema as acp_v1;

    let agent = SpawnedAgent::spawn(spec).map_err(|error| SessionError::Spawn(error.to_string()))?;
    Client
        .v1()
        .name("aacode-acp-client")
        .connect_with(agent.transport, async move |connection: ConnectionTo<agent_client_protocol::Agent>| {
            let init = connection.send_request(acp_v1::InitializeRequest::new(
                schema::ProtocolVersion::V1,
            )).block_task().await?;
            let mut result = AcpProbeResult {
                initialize_response: AcpInitializeResponse::V1(init.clone()),
                ..Default::default()
            };

            // 临时 session 读模型目录（initialize 不声明模型）。
            if let Ok(cwd) = std::env::current_dir() {
                if let Ok(opened) = connection
                    .send_request(acp_v1::NewSessionRequest::new(cwd.clone()))
                    .block_task().await
                {
                    let sid = opened.session_id.clone();
                    if let Ok(request) = UntypedMessage::new(
                        "session/new",
                        serde_json::json!({ "cwd": cwd.to_string_lossy(), "mcpServers": [] }),
                    ) {
                        if let Ok(raw) = connection.send_request(request).block_task().await {
                            if let Ok(parsed) = serde_json::from_value::<NewSessionResponse>(raw.clone()) {
                                result.new_session_response = parsed;
                            }
                            if let Some(sid) = raw.get("sessionId").and_then(|v| v.as_str()) {
                                let sid = sid.to_owned();
                                if result.initialize_response.capabilities().session().delete() {
                                    let _ = connection
                                        .send_request(acp_v1::DeleteSessionRequest::new(sid))
                                        .block_task().await;
                                }
                            }
                        }
                    }
                    if let Some(raw_options) = &opened.config_options {
                        let (models, current) = models_from_v1(raw_options);
                        // model select 的 config id，用于逐模型切换。
                        let model_config_id = raw_options.iter().find_map(|option| {
                            if matches!(option.category, Some(acp_v1::SessionConfigOptionCategory::Model))
                                && matches!(option.kind, acp_v1::SessionConfigKind::Select(_))
                            {
                                Some(option.id.clone())
                            } else {
                                None
                            }
                        });
                        result.models = ModelSelect {
                            current_value: current
                                .clone()
                                .map(acp_types::SessionConfigValueIdV2::new),
                            options: models.clone(),
                        };
                        result.models_discovered_from_select = true;
                        // 初始 options 属于当前模型，归档供 picker 显示。
                        if let Some(current_id) = &current {
                            let projected = config_options_from_v1(raw_options);
                            let other: Vec<ConfigOption> = projected
                                .into_iter()
                                .filter(|option| option.category != "model")
                                .collect();
                            result.model_options.insert(current_id.clone(), other);
                        }
                        // 逐模型切换读取专属 options：v1 的 set_config_option 响应直接带完整 options，
                        // 不需要通知。单个失败忽略；最后恢复原模型。
                        if let (Some(config_id), Some(original)) = (model_config_id, current) {
                            const MAX_MODELS: usize = 24;
                            for model in models.iter().take(MAX_MODELS) {
                                if model.value == original {
                                    continue;
                                }
                                if let Ok(response) = connection
                                    .send_request(acp_v1::SetSessionConfigOptionRequest::new(
                                        sid.clone(),
                                        config_id.clone(),
                                        model.value.as_str(),
                                    ))
                                    .block_task().await
                                {
                                    let projected = config_options_from_v1(&response.config_options);
                                    let other: Vec<ConfigOption> = projected
                                        .into_iter()
                                        .filter(|option| option.category != "model")
                                        .collect();
                                    result.model_options.insert(model.value.clone(), other);
                                }
                            }
                            // 恢复原模型，避免 probe 改掉 agent 的默认选择。
                            let _ = connection
                                .send_request(acp_v1::SetSessionConfigOptionRequest::new(
                                    sid.clone(),
                                    config_id,
                                    original.as_str(),
                                ))
                                .block_task().await;
                        }
                    }
                    let sid = sid;
                    if result.initialize_response.capabilities().session().delete() {
                        let _ = connection
                            .send_request(acp_v1::DeleteSessionRequest::new(sid))
                            .block_task().await;
                    }
                }
            }
            Ok(result)
        })
        .await
        .map_err(SessionError::from)
}
