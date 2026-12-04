//! 已认证方法在 server 侧的实现，按领域分模块。
//!
//! 一个方法要在三处留下痕迹，缺一处编译不过：
//! 1. [`aacode_contracts::ClientMethod`] 的变体（wire 契约）；
//! 2. [`aacode_rpc::Method`] 的实现（请求 / 应答类型绑定）；
//! 3. 本模块 [`Handler`] 的实现与 [`dispatch`] 里的分支（server 行为）。
//!
//! [`dispatch`] 对 `ClientMethod` 的 match 是穷尽的：新增变体时编译器会指出缺哪个分支；
//! 分支里的 `call::<M>` 要求 `M: Handler`（进而 `M: Method`），所以三者不会各自漂移。

mod agents;
mod clients;
mod projects;
mod settings;
mod subscriptions;
mod threads;

use std::sync::Arc;

use aacode_contracts::{ClientMethod, ResourceKind, ResponseError, ResponseResult};
use aacode_rpc::Method;
use aacode_rpc::method::{
    AgentAdd, AgentList, AgentListSessions, AgentProviderInstancesSet, Cancel, Capabilities,
    ClientList, ClientRevoke, ConfigOptionSet, ElicitationDecide, FavoriteModelsSet,
    NewThreadAndPrompt, PermissionDecide, ProjectAdd, ProjectBrowse, ProjectList, ProjectRemove,
    ProjectUpdate, Prompt, SettingsGet, SettingsSet, ThreadClose, ThreadContinue, ThreadFork,
    ThreadImport, ThreadList, ThreadNew, ThreadSetTitle, Unsubscribe, WorktreeCreate,
};

use crate::state::ServerState;

/// 一次已认证方法调用的上下文。
pub(crate) struct Ctx<'a> {
    pub(crate) state: &'a Arc<ServerState>,
    /// 发起调用的连接：退订这类连接级操作需要它。
    pub(crate) connection: u64,
}

/// server 侧的一个方法实现：`Method` 给出 wire 契约，这里给行为。
pub(crate) trait Handler: Method {
    async fn handle(
        ctx: &Ctx<'_>,
        request: Self::Request,
    ) -> Result<Self::Response, ResponseError>;
}

/// 调一个 handler 并把结果封成 wire 应答。
async fn call<M: Handler>(ctx: &Ctx<'_>, request: M::Request) -> ResponseResult {
    match M::handle(ctx, request).await {
        Ok(response) => M::encode_response(response),
        Err(error) => ResponseResult::Error(error),
    }
}

/// 找不到目标：`id` 原样带回，客户端据此知道自己给的是什么。
pub(crate) fn not_found(resource: ResourceKind, id: impl Into<String>) -> ResponseError {
    ResponseError::NotFound {
        resource,
        id: id.into(),
    }
}

/// 分发一条已认证方法。返回 `None` 表示订阅分支自己发了流项。
///
/// 拿走 `Arc`（而不是借用）：调用方把它放进独立任务里跑，让慢方法不挡住
/// 同一连接上的控制帧（中断 / 心跳 / 确认）。
pub(crate) async fn dispatch(
    state: Arc<ServerState>,
    connection: u64,
    request_id: u64,
    method: ClientMethod,
) -> Option<ResponseResult> {
    let ctx = Ctx {
        state: &state,
        connection,
    };
    Some(match method {
        // Auth 由连接层处理（要登记 hub、换掉本地发送端）；这里只可能是重复认证。
        ClientMethod::Auth(_) => ResponseResult::Ack,

        // —— 流 ——：先订阅进缓冲，再补快照 / 重放，见 `subscriptions`。
        ClientMethod::SubscribeShell(request) => {
            subscriptions::subscribe_shell(&ctx, request_id, request).await;
            return None;
        }
        ClientMethod::SubscribeThread(request) => {
            subscriptions::subscribe_thread(&ctx, request_id, request).await;
            return None;
        }
        ClientMethod::SubscribeServerConfig => {
            subscriptions::subscribe_server_config(&ctx, request_id);
            return None;
        }

        // —— 一元方法 ——：方法名 ↔ handler 一一对应，全部走 `Method` 的请求/应答契约。
        ClientMethod::Unsubscribe(request) => call::<Unsubscribe>(&ctx, request).await,
        ClientMethod::ClientList => call::<ClientList>(&ctx, ()).await,
        ClientMethod::ClientRevoke(request) => call::<ClientRevoke>(&ctx, request).await,
        ClientMethod::ThreadList => call::<ThreadList>(&ctx, ()).await,
        ClientMethod::AgentList => call::<AgentList>(&ctx, ()).await,
        ClientMethod::AgentAdd(request) => call::<AgentAdd>(&ctx, request).await,
        ClientMethod::AgentProviderInstancesSet(request) => {
            call::<AgentProviderInstancesSet>(&ctx, request).await
        }
        ClientMethod::FavoriteModelsSet(request) => {
            call::<FavoriteModelsSet>(&ctx, request).await
        }
        ClientMethod::SettingsGet(request) => call::<SettingsGet>(&ctx, request).await,
        ClientMethod::SettingsSet(request) => call::<SettingsSet>(&ctx, request).await,
        ClientMethod::Capabilities(request) => call::<Capabilities>(&ctx, request).await,
        ClientMethod::ThreadFork(request) => call::<ThreadFork>(&ctx, request).await,
        ClientMethod::AgentListSessions(request) => {
            call::<AgentListSessions>(&ctx, request).await
        }
        ClientMethod::ThreadImport(request) => call::<ThreadImport>(&ctx, request).await,
        ClientMethod::ProjectList => call::<ProjectList>(&ctx, ()).await,
        ClientMethod::ProjectAdd(request) => call::<ProjectAdd>(&ctx, request).await,
        ClientMethod::ProjectUpdate(request) => call::<ProjectUpdate>(&ctx, request).await,
        ClientMethod::WorktreeCreate(request) => call::<WorktreeCreate>(&ctx, request).await,
        ClientMethod::ProjectRemove(request) => call::<ProjectRemove>(&ctx, request).await,
        ClientMethod::ProjectBrowse(request) => call::<ProjectBrowse>(&ctx, request).await,
        ClientMethod::ThreadNew(request) => call::<ThreadNew>(&ctx, request).await,
        ClientMethod::NewThreadAndPrompt(request) => {
            call::<NewThreadAndPrompt>(&ctx, request).await
        }
        ClientMethod::ThreadContinue(request) => call::<ThreadContinue>(&ctx, request).await,
        ClientMethod::Prompt(request) => call::<Prompt>(&ctx, request).await,
        ClientMethod::ThreadSetTitle(request) => call::<ThreadSetTitle>(&ctx, request).await,
        ClientMethod::ThreadClose(request) => call::<ThreadClose>(&ctx, request).await,
        ClientMethod::ConfigOptionSet(request) => call::<ConfigOptionSet>(&ctx, request).await,
        ClientMethod::Cancel(request) => call::<Cancel>(&ctx, request).await,
        ClientMethod::PermissionDecide(request) => call::<PermissionDecide>(&ctx, request).await,
        ClientMethod::ElicitationDecide(request) => call::<ElicitationDecide>(&ctx, request).await,
    })
}
