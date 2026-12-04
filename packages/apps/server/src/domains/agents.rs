//! agent 配置与能力：列表、运行时新增、provider 实例写回、会话发现、能力探测。

use acp_types::{AgentDescriptor, DiscoveredAgentSession};
use aacode_contracts::{
    AgentAddRequest, AgentCapabilities, AgentListSessionsRequest, AgentProviderInstancesSetRequest,
    CapabilitiesRequest,
};
use aacode_rpc::errors::{Never, RejectedError};
use aacode_rpc::method::{
    AgentAdd, AgentList, AgentListSessions, AgentProviderInstancesSet, Capabilities,
};

use super::{Ctx, Handler};
use crate::state::{publish_agents, spawn_agent_refresh};

impl Handler for AgentList {
    async fn handle(ctx: &Ctx<'_>, _request: ()) -> Result<Vec<AgentDescriptor>, Never> {
        // 先回当前列表（可能是启动时探测的旧结果），再后台刷新；
        // 探测有变化时会沿 server 配置流推一份 `agent_provider_statuses`。
        // 应答只是拷贝：客户端不要用它覆盖投影（配置流才是权威来源）。
        let agents = ctx.state.agents.list();
        spawn_agent_refresh(ctx.state);
        Ok(agents)
    }
}

impl Handler for AgentAdd {
    async fn handle(ctx: &Ctx<'_>, request: AgentAddRequest) -> Result<(), RejectedError> {
        let changed = ctx
            .state
            .agents
            .add_custom(request.command, request.args, request.name)
            .map_err(RejectedError::new)?;
        publish_agents(ctx.state, changed);
        spawn_agent_refresh(ctx.state);
        Ok(())
    }
}

impl Handler for AgentProviderInstancesSet {
    async fn handle(
        ctx: &Ctx<'_>,
        request: AgentProviderInstancesSetRequest,
    ) -> Result<(), RejectedError> {
        // 全量替换：校验 + 写回 settings.jsonc，然后整体广播。
        let changed = ctx
            .state
            .agents
            .set(request.instances)
            .map_err(RejectedError::new)?;
        publish_agents(ctx.state, changed);
        // registry 索引可能还没拉过：后台补齐后可能新增可启动条目。
        spawn_agent_refresh(ctx.state);
        Ok(())
    }
}

impl Handler for AgentListSessions {
    async fn handle(
        ctx: &Ctx<'_>,
        request: AgentListSessionsRequest,
    ) -> Result<Vec<DiscoveredAgentSession>, RejectedError> {
        ctx.state
            .agents
            .list_sessions(&request.agents)
            .await
            .map_err(RejectedError::new)
    }
}

impl Handler for Capabilities {
    async fn handle(
        ctx: &Ctx<'_>,
        request: CapabilitiesRequest,
    ) -> Result<AgentCapabilities, RejectedError> {
        // 走缓存：命中（签名一致 + TTL 内）直接回，否则 probe 并写回。
        // 模型列表只来自 agent 自己的 configOptions（严格 ACP），不用 manifest 兜底。
        let spec = ctx
            .state
            .agents
            .spec(&request.agent)
            .map_err(RejectedError::new)?;
        let capabilities = ctx
            .state
            .capabilities
            .get(&request.agent, &spec)
            .await
            .map_err(RejectedError::new)?;
        Ok(AgentCapabilities {
            agent: request.agent,
            capabilities,
        })
    }
}
