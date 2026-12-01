//! server 配置投影：整份 `Snapshot` 建立基准，之后按事件种类替换对应字段。
//!
//! 对齐 t3code 的 `serverConfigProjection.ts`：wire 上没有版本号，新鲜度靠三件事保证——
//! 每条连接的第一项一定是 `Snapshot`、server 侧内容去重（不变不发）、以及这里的
//! 「内容相同就不算变化」（重连时 Snapshot 与随后的事件可能内容一致）。
//!
//! 现在只有一个字段（agent provider 列表），但结构按「每种独立变化的东西一类事件」
//! 摆好：以后加配置项时，只需要多一个 `apply_*` 分支，不必再动客户端。

use acp_types::AgentDescriptor;
use aacode_contracts::{ServerConfig, ServerConfigItem};

/// server 配置的本地投影。还没收到 `Snapshot` 时为空。
#[derive(Debug, Default)]
pub struct ServerConfigState {
    config: ServerConfig,
    /// 收到过 `Snapshot`：在此之前配置不可信（可能被整份换掉）。
    loaded: bool,
}

impl ServerConfigState {
    pub fn agents(&self) -> &[AgentDescriptor] {
        &self.config.agents
    }

    /// 是否已经拿到过订阅起点。
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// 应用一项；返回是否真的变了。
    pub(crate) fn apply(&mut self, item: ServerConfigItem) -> bool {
        match item {
            // 订阅起点 / 重连起点：整份替换。布局与字段都按它重置。
            ServerConfigItem::Snapshot { config } => {
                let changed = !self.loaded || self.config != config;
                self.config = config;
                self.loaded = true;
                changed
            }
            // 探测结果：只换 agents，其它配置项不动。
            ServerConfigItem::AgentProviderStatuses { agents } => {
                self.replace_agents(agents)
            }
        }
    }

    /// 覆盖 agent provider 列表（一次查询的应答也走这里）。
    pub(crate) fn replace_agents(&mut self, agents: Vec<AgentDescriptor>) -> bool {
        if self.config.agents == agents {
            return false;
        }
        self.config.agents = agents;
        true
    }
}
