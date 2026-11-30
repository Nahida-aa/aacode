//! 离线测试 agent：每次 prompt 都请求一次权限，然后输出文本。
//!
//! 用于验证 aacode-cli 的权限交互路径，不连任何真实模型、不产生费用。
//!
//! ```bash
//! cargo run -p acp_runtime --example permission_agent
//! # 另一个终端：
//! aacode-cli acp ./target/debug/examples/permission_agent "test"
//! ```

use agent_client_protocol::v2::{ConnectionTo, Responder, schema};
use agent_client_protocol::{Agent, Client, Result, Stdio};

fn send_update(
    connection: &ConnectionTo<Client>,
    session_id: &schema::SessionId,
    update: schema::SessionUpdate,
) -> Result<()> {
    connection.send_notification(schema::UpdateSessionNotification::new(
        session_id.clone(),
        update,
    ))
}

#[tokio::main]
async fn main() -> Result<()> {
    Agent
        .v2()
        .name("permission-test-agent")
        .on_receive_request(
            async |request: schema::InitializeRequest,
                   responder: Responder<schema::InitializeResponse>,
                   _connection: ConnectionTo<Client>| {
                responder.respond(
                    schema::InitializeResponse::new(
                        request.protocol_version,
                        schema::Implementation::new("permission-test-agent", env!("CARGO_PKG_VERSION")),
                    )
                    .capabilities(schema::AgentCapabilities::new().session(schema::SessionCapabilities::new())),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |request: schema::NewSessionRequest,
                   responder: Responder<schema::NewSessionResponse>,
                   connection: ConnectionTo<Client>| {
                let session_id = schema::SessionId::new("permission-session");
                responder.respond(schema::NewSessionResponse::new(session_id.clone()))?;
                send_update(
                    &connection,
                    &session_id,
                    schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(
                        schema::IdleStateUpdate::new(),
                    )),
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |request: schema::PromptRequest,
                   responder: Responder<schema::PromptResponse>,
                   connection: ConnectionTo<Client>| {
                let session_id = request.session_id.clone();
                responder.respond(schema::PromptResponse::new(
                    schema::MessageId::new("accepted"),
                ))?;

                // 工作放到后台 task：request handler 内直接 await 另一个
                // request 的 response 会把连接驱动卡住（重入死锁）。
                tokio::spawn(async move {
                    let run = async {
                        send_update(
                            &connection,
                            &session_id,
                            schema::SessionUpdate::StateUpdate(schema::StateUpdate::Running(
                                schema::RunningStateUpdate::new(),
                            )),
                        )?;

                        let permission = schema::RequestPermissionRequest::new(
                            session_id.clone(),
                            "允许测试工具运行？",
                            vec![
                                schema::PermissionOption::new(
                                    "allow",
                                    "允许一次",
                                    schema::PermissionOptionKind::AllowOnce,
                                ),
                                schema::PermissionOption::new(
                                    "reject",
                                    "拒绝",
                                    schema::PermissionOptionKind::RejectOnce,
                                ),
                            ],
                        );
                        std::fs::write("/tmp/opencode/agent-perm.log", "before send\n").ok();
                        let sent = connection.send_request_to(Client, permission);
                        let decision = match tokio::time::timeout(
                            std::time::Duration::from_secs(10),
                            sent.block_task(),
                        ).await {
                            Ok(result) => result?,
                            Err(_) => {
                                std::fs::write("/tmp/opencode/agent-perm.log", "TIMEOUT\n").ok();
                                return Ok(());
                            }
                        };
                        std::fs::write(
                            "/tmp/opencode/agent-perm.log",
                            format!("after send: {decision:?}\n"),
                        ).ok();

                        let outcome = match decision.outcome {
                            schema::RequestPermissionOutcome::Selected(selected) => {
                                format!("permission granted: {}", selected.option_id)
                            }
                            _ => "permission denied".to_owned(),
                        };

                        // 请求一个表单字段，验证 elicitation 路径
                        use agent_client_protocol::v2::schema as s2;
                        let mut properties = indexmap::IndexMap::new();
                        properties.insert(
                            "color".to_owned(),
                            s2::ElicitationPropertySchema::String(s2::StringPropertySchema::new()),
                        );
                        let schema_req = s2::CreateElicitationRequest::new(
                            s2::ElicitationMode::Form(s2::ElicitationFormMode::new(
                                s2::ElicitationSessionScope::new(session_id.clone()),
                                {
                                    let mut schema = s2::ElicitationSchema::new();
                                    schema.properties = properties;
                                    schema.required = Some(vec!["color".to_owned()]);
                                    schema
                                },
                            )),
                            "What is your favorite color?",
                        );
                        let answer = connection.send_request_to(Client, schema_req).block_task().await?;
                        let outcome2 = format!("{outcome}; elicitation={:?}", answer.action);

                        send_update(
                            &connection,
                            &session_id,
                            schema::SessionUpdate::AgentMessageChunk(schema::ContentChunk::new(
                                schema::ContentBlock::from(outcome2),
                                schema::MessageId::new("result"),
                            )),
                        )?;
                        send_update(
                            &connection,
                            &session_id,
                            schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(
                                schema::IdleStateUpdate::new()
                                    .stop_reason(schema::StopReason::EndTurn),
                            )),
                        )
                    };
                    if let Err(error) = run.await {
                        eprintln!("后台任务错误: {error}");
                    }
                });
                Ok(())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async |_request: schema::CloseSessionRequest,
                   responder: Responder<schema::CloseSessionResponse>,
                   _connection: ConnectionTo<Client>| {
                responder.respond(schema::CloseSessionResponse::new())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_to(Stdio::new())
        .await
}
