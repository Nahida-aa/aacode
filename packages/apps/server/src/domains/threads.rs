//! 会话（线程）：新建 / 导入 / 分叉 / 交接、prompt 与交互回执、改名与关闭。

use std::path::PathBuf;

use acp_runtime::SessionInput;
use acp_types::{ImportedThread, ModelSelection};
use aacode_contracts::{
    CancelRequest, ConfigOptionSetRequest, ElicitationDecideRequest, NewThreadAndPromptRequest,
    PermissionDecideRequest, PromptRequest, ShellEvent, ThreadCloseRequest, ThreadContinueRequest,
    ThreadCreated, ThreadForkRequest, ThreadImportRequest, ThreadLocation, ThreadNewRequest,
    ThreadSetTitleRequest, ThreadShell, ThreadTitleChanged,
};
use aacode_rpc::errors::{Never, ThreadError};
use aacode_rpc::method::{
    Cancel, ConfigOptionSet, ElicitationDecide, NewThreadAndPrompt, PermissionDecide, Prompt,
    ThreadClose, ThreadContinue, ThreadFork, ThreadImport, ThreadList, ThreadModelSelectionSet,
    ThreadNew, ThreadSetTitle,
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
        let model_selection =
            resolve_model_selection(ctx.state, &request.agent, request.model_selection);
        let id = ctx
            .state
            .threads
            .create(
                &request.agent,
                &project.id,
                PathBuf::from(&project.path),
                model_selection,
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
        let model_selection =
            resolve_model_selection(ctx.state, &request.agent, request.model_selection);
        let title = title_seed_from_prompt(&request.text);
        let id = ctx
            .state
            .threads
            .create(
                &request.agent,
                &project.id,
                PathBuf::from(&project.path),
                model_selection,
                title,
            )
            .await
            .map_err(ThreadError::rejected)?;
        let thread = publish_created_meta(ctx, &id)?;
        // 首条消息固定 steer；模型已随建线程写进线程壳，会话循环应用后再发。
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
        let model_selection =
            resolve_model_selection(ctx.state, &request.agent, request.model_selection);
        let id = ctx
            .state
            .threads
            .create_continued(&request.parent_thread_id, &request.agent, model_selection)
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
            // 这一回合用的模型来自线程壳（对齐 t3code：run 用线程自己的选择，
            // prompt 不再携带模型）。会话循环先应用它，再发 prompt。
            let model_selection = ctx
                .state
                .threads
                .summary(&request.thread_id)
                .and_then(|thread| thread.model_selection);
            if let Some(selection) = model_selection {
                input = input.with_model_selection(selection);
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
            .end_scope(&StreamScope::thread(request.thread_id));
        Ok(())
    }
}

impl Handler for ConfigOptionSet {
    async fn handle(
        ctx: &Ctx<'_>,
        request: ConfigOptionSetRequest,
    ) -> Result<(), Never> {
        if let Some(handle) = ctx.state.threads.handle(&request.thread_id).await {
            // 模型选择要记在线程上：重开线程时按它重新应用；其它选项只影响当前会话。
            ctx.state
                .threads
                .remember_config_choice(&request.thread_id, &request.choice);
            let _ = handle.config_tx.send(request.choice);
        }
        Ok(())
    }
}

impl Handler for ThreadModelSelectionSet {
    async fn handle(
        ctx: &Ctx<'_>,
        request: aacode_contracts::ThreadModelSelectionSetRequest,
    ) -> Result<(), ThreadError> {
        // 对齐 t3code `thread.model-selection.set`：先校验再写线程状态。
        let Some(thread) = ctx.state.threads.summary(&request.thread_id) else {
            return Err(ThreadError::thread_not_found(request.thread_id));
        };
        if request.model_selection.agent_id != thread.agent_id {
            return Err(ThreadError::invalid_params(format!(
                "模型选择属于 agent {}，线程属于 {}",
                request.model_selection.agent_id, thread.agent_id
            )));
        }
        let options = ctx.state.threads.cached_config_options(&request.thread_id);
        if !options.is_empty() {
            // 有可选列表就按它校验（对齐 t3code `validateModelSelection` → invalid params）。
            acp_runtime::validate_model_selection(&options, &request.model_selection)
                .map_err(|error| ThreadError::invalid_params(error.to_string()))?;
        }
        // 线程壳是权威状态：先写并广播，活会话再应用（agent 确认后经 options 回调刷新）。
        ctx.state
            .threads
            .record_model_selection(&request.thread_id, request.model_selection.clone());
        if let Some(handle) = ctx.state.threads.handle(&request.thread_id).await {
            if let Ok(choices) =
                acp_runtime::model_selection_choices(&options, &request.model_selection)
            {
                for choice in acp_runtime::pending_choices(&options, choices) {
                    let _ = handle.config_tx.send(choice);
                }
            }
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

/// 线程的模型选择：显式选择优先，否则用设置里该 agent 的默认模型。
///
/// `agent` 是新建线程的 agent，是权威值：选择里的 `agent_id` 会被它覆盖（客户端可能
/// 带着草稿 agent 的 id 过来）。它只是线程壳 `model_selection` 的初值，真正生效在
/// `session/new` 拿到 config options 之后。
fn resolve_model_selection(
    state: &ServerState,
    agent: &str,
    explicit: Option<ModelSelection>,
) -> Option<ModelSelection> {
    if let Some(mut selection) = explicit {
        selection.agent_id = agent.to_owned();
        return Some(selection);
    }
    let default = state
        .settings
        .read()
        .expect("settings 锁")
        .default_model(agent)
        .map(str::to_owned);
    default.map(|model| ModelSelection::new(agent, model))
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
