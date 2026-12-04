//! 会话（线程）：新建 / 导入 / 分叉 / 交接、prompt 与交互回执、改名与关闭。

use std::path::PathBuf;

use acp_runtime::SessionInput;
use acp_types::{ConfigOptionChoice, ConfigOptionValueChoice, ImportedThread};
use aacode_contracts::{
    CancelRequest, ConfigOptionSetRequest, ElicitationDecideRequest, NewThreadAndPromptRequest,
    PermissionDecideRequest, PromptRequest, ShellEvent, ThreadCloseRequest, ThreadContinueRequest,
    ThreadCreated, ThreadForkRequest, ThreadImportRequest, ThreadLocation, ThreadNewRequest,
    ThreadSetTitleRequest, ThreadShell, ThreadTitleChanged,
};
use aacode_rpc::errors::{Never, ThreadError};
use aacode_rpc::method::{
    Cancel, ConfigOptionSet, ElicitationDecide, NewThreadAndPrompt, PermissionDecide, Prompt,
    ThreadClose, ThreadContinue, ThreadFork, ThreadImport, ThreadList, ThreadNew, ThreadSetTitle,
};
use aacode_rpc::StreamScope;

use super::{Ctx, Handler};
use crate::handoff::compose_prompt;
use crate::state::{ServerState, publish_project, publish_shell, publish_thread_shell};
use crate::thread_store::title_seed_from_prompt;

impl Handler for ThreadList {
    async fn handle(ctx: &Ctx<'_>, _request: ()) -> Result<Vec<ThreadShell>, Never> {
        Ok(ctx.state.threads.list())
    }
}

impl Handler for ThreadNew {
    async fn handle(
        ctx: &Ctx<'_>,
        request: ThreadNewRequest,
    ) -> Result<ThreadCreated, ThreadError> {
        // cwd 从项目取，客户端不给裸路径。
        let Some(project) = ctx.state.projects.get(&request.project_id) else {
            return Err(ThreadError::project_not_found(request.project_id));
        };
        let model = resolve_model(ctx.state, &request.agent, request.model);
        let id = ctx
            .state
            .threads
            .create(
                &request.agent,
                &project.id,
                PathBuf::from(&project.path),
                model,
                None,
            )
            .await
            .map_err(ThreadError::rejected)?;
        let thread = publish_created_meta(ctx, &id)?;
        Ok(ThreadCreated {
            thread_id: id,
            thread,
        })
    }
}

impl Handler for NewThreadAndPrompt {
    async fn handle(
        ctx: &Ctx<'_>,
        request: NewThreadAndPromptRequest,
    ) -> Result<ThreadCreated, ThreadError> {
        // new_and_prompt 是一个动作（对齐 t3code launchThread）：server 从首条 prompt
        // 派生标题，建线程并提交它。
        let Some(project) = ctx.state.projects.get(&request.project_id) else {
            return Err(ThreadError::project_not_found(request.project_id));
        };
        let model = resolve_model(ctx.state, &request.agent, request.model);
        let title = title_seed_from_prompt(&request.text);
        let id = ctx
            .state
            .threads
            .create(
                &request.agent,
                &project.id,
                PathBuf::from(&project.path),
                model,
                title,
            )
            .await
            .map_err(ThreadError::rejected)?;
        let thread = publish_created_meta(ctx, &id)?;
        // 首条消息固定 steer；model 已随建线程应用，不再单独 set_config_option。
        if let Some(handle) = ctx.state.threads.handle(&id).await {
            let _ = handle.input_tx.send(SessionInput::steer(request.text));
        }
        Ok(ThreadCreated {
            thread_id: id,
            thread,
        })
    }
}

impl Handler for ThreadContinue {
    async fn handle(
        ctx: &Ctx<'_>,
        request: ThreadContinueRequest,
    ) -> Result<ThreadCreated, ThreadError> {
        // 跨 agent 不换原线程：新建一条线程，父线程的元数据 / 会话 / 条目都不动。
        if ctx.state.threads.summary(&request.parent_thread_id).is_none() {
            return Err(ThreadError::thread_not_found(request.parent_thread_id));
        }
        // 模型语义与 ThreadNew 一致：显式选择优先，否则用该 agent 的默认模型。
        let model = resolve_model(ctx.state, &request.agent, request.model);
        let id = ctx
            .state
            .threads
            .create_continued(&request.parent_thread_id, &request.agent, model)
            .await
            .map_err(ThreadError::rejected)?;
        let thread = publish_created_meta(ctx, &id)?;
        Ok(ThreadCreated {
            thread_id: id,
            thread,
        })
    }
}

impl Handler for ThreadFork {
    async fn handle(
        ctx: &Ctx<'_>,
        request: ThreadForkRequest,
    ) -> Result<ThreadCreated, ThreadError> {
        let capabilities = ctx
            .state
            .agents
            .capabilities(&request.agent)
            .await
            .map_err(ThreadError::rejected)?;
        if !capabilities
            .initialize_response
            .capabilities()
            .session()
            .fork()
        {
            return Err(ThreadError::unsupported(format!(
                "agent {} 不支持 session/fork",
                request.agent
            )));
        }
        // 客户端传的是我们内部 thread id；ACP fork 要的是 agent 的 id。
        let Some(parent) = ctx.state.threads.summary(&request.parent_thread_id) else {
            return Err(ThreadError::thread_not_found(request.parent_thread_id));
        };
        if parent.session_id.is_none() {
            return Err(ThreadError::unsupported(format!(
                "会话 {} 还没连上 agent，无法 fork",
                request.parent_thread_id
            )));
        }
        let id = ctx
            .state
            .threads
            .create_fork(&request.agent, &parent)
            .await
            .map_err(ThreadError::rejected)?;
        let thread = publish_created_meta(ctx, &id)?;
        Ok(ThreadCreated {
            thread_id: id,
            thread,
        })
    }
}

impl Handler for ThreadImport {
    async fn handle(
        ctx: &Ctx<'_>,
        request: ThreadImportRequest,
    ) -> Result<Vec<ImportedThread>, ThreadError> {
        let resolved = ctx
            .state
            .agents
            .resolve_import(&request.selections)
            .await
            .map_err(ThreadError::rejected)?;
        let mut imported = Vec::new();
        for item in resolved {
            let (project, changed) = ctx
                .state
                .projects
                .ensure(&item.session.cwd)
                .map_err(ThreadError::rejected)?;
            if changed {
                publish_project(ctx.state, project.clone()).await;
            }
            let id = ctx
                .state
                .threads
                .import(
                    &item.agent,
                    item.session.id.clone(),
                    PathBuf::from(&item.session.cwd),
                    item.session.title.clone(),
                    item.session.updated_at.clone(),
                    &project.id,
                )
                .await;
            publish_created_meta(ctx, &id)?;
            imported.push(ImportedThread {
                agent: item.agent,
                agent_session_id: item.session.id,
                thread_id: id,
                cwd: item.session.cwd,
                title: item.session.title,
            });
        }
        Ok(imported)
    }
}

impl Handler for Prompt {
    async fn handle(ctx: &Ctx<'_>, request: PromptRequest) -> Result<(), Never> {
        // t3code：首条 prompt 的标题由 server 从消息文本派生（seedsUntitledThread）。
        ctx.state
            .threads
            .title_from_first_prompt(&request.thread_id, &request.text);
        if let Some(handle) = ctx.state.threads.handle(&request.thread_id).await {
            // 跨 agent 接手的新线程：第一次 prompt 前现读父线程历史、拼上交接
            // 上下文（消费即清）。原线程不被触碰。
            let text = match ctx.state.threads.take_pending_context(&request.thread_id).await {
                Some(context) => compose_prompt(&context, &request.text),
                None => request.text,
            };
            let mut input = if request.steer {
                SessionInput::steer(text)
            } else {
                SessionInput::follow_up(text)
            };
            // 同 agent 的草稿模型随这条 prompt 提交：会话循环会先应用再发 prompt。
            if let Some(value) = request.model {
                input = input.with_model(ConfigOptionChoice {
                    config_id: "model".to_owned(),
                    value: ConfigOptionValueChoice::Id { value },
                });
            }
            let _ = handle.input_tx.send(input);
        }
        Ok(())
    }
}

impl Handler for ThreadSetTitle {
    async fn handle(
        ctx: &Ctx<'_>,
        request: ThreadSetTitleRequest,
    ) -> Result<ThreadTitleChanged, ThreadError> {
        // 0009：能力检测、乐观写入与回填/回滚都在 store 里完成；
        // 只有 agent 接受改名才算成功，回滚 / 不支持走错误通道。
        let title = ctx
            .state
            .threads
            .set_title(&request.thread_id, request.title)
            .await?;
        Ok(ThreadTitleChanged {
            thread_id: request.thread_id,
            title,
        })
    }
}

impl Handler for ThreadClose {
    async fn handle(ctx: &Ctx<'_>, request: ThreadCloseRequest) -> Result<(), Never> {
        // 先取元信息：删除后列表里就没有它了，壳流要用它标 location。
        let summary = ctx.state.threads.summary(&request.thread_id);
        // drop handle（关闭 input_tx/decision_tx）→ session loop 退出 →
        // terminal settlement 在 session task 里完成。
        ctx.state.threads.remove(&request.thread_id).await;
        if let Some(thread) = summary {
            publish_shell(
                ctx.state,
                ShellEvent::ThreadRemoved {
                    location: ThreadLocation::of(&thread),
                    thread_id: request.thread_id.clone(),
                },
            );
        }
        // 线程没了 = 它的流也没有后续内容：给还在订阅它的客户端一个明确终态，
        // 而不是让那条流永远安静地挂着。
        ctx.state
            .hub
            .end_scope(&StreamScope::Thread(request.thread_id));
        Ok(())
    }
}

impl Handler for ConfigOptionSet {
    async fn handle(
        ctx: &Ctx<'_>,
        request: ConfigOptionSetRequest,
    ) -> Result<(), Never> {
        if let Some(handle) = ctx.state.threads.handle(&request.thread_id).await {
            let _ = handle.config_tx.send(request.choice);
        }
        Ok(())
    }
}

impl Handler for Cancel {
    async fn handle(ctx: &Ctx<'_>, request: CancelRequest) -> Result<(), Never> {
        if let Some(handle) = ctx.state.threads.handle(&request.thread_id).await {
            let _ = handle.cancel_tx.send(());
        }
        Ok(())
    }
}

impl Handler for PermissionDecide {
    async fn handle(
        ctx: &Ctx<'_>,
        request: PermissionDecideRequest,
    ) -> Result<(), Never> {
        if let Some(handle) = ctx.state.threads.handle(&request.thread_id).await {
            let _ = handle.permission_tx.send(request.decision);
        }
        ctx.state.threads.clear_pending(&request.thread_id);
        Ok(())
    }
}

impl Handler for ElicitationDecide {
    async fn handle(
        ctx: &Ctx<'_>,
        request: ElicitationDecideRequest,
    ) -> Result<(), Never> {
        if let Some(handle) = ctx.state.threads.handle(&request.thread_id).await {
            let _ = handle.elicitation_tx.send(request.decision);
        }
        ctx.state.threads.clear_pending(&request.thread_id);
        Ok(())
    }
}

/// 显式选择优先；没选就用设置里该 agent 的默认模型。它只是会话 model 字段的初值，
/// 真正生效在 `session/new` 拿到 config options 之后。
fn resolve_model(
    state: &ServerState,
    agent: &str,
    explicit: Option<String>,
) -> Option<String> {
    let default = state
        .settings
        .read()
        .expect("settings 锁")
        .default_model(agent)
        .map(str::to_owned);
    explicit.or(default)
}

/// 建线程 / 导入之后取它的壳并广播；拿不到元信息是 server 内部不一致。
fn publish_created_meta(ctx: &Ctx<'_>, id: &str) -> Result<ThreadShell, ThreadError> {
    let thread = ctx
        .state
        .threads
        .summary(id)
        .ok_or_else(|| ThreadError::internal("缺失会话元信息"))?;
    publish_thread_shell(ctx.state, thread.clone());
    Ok(thread)
}
