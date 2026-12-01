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

use crate::Source;

/// server 配置的本地投影。还没收到 `Snapshot` 时为空。
#[derive(Debug, Default)]
pub struct ServerConfigState {
    config: ServerConfig,
    /// 内容来自哪里：缓存水合后是 [`Source::Cache`]，配置流一到就是 [`Source::Live`]。
    source: Source,
}

impl ServerConfigState {
    pub fn agents(&self) -> &[AgentDescriptor] {
        &self.config.agents
    }

    /// 是否已经有内容（缓存或 live）。
    pub fn is_loaded(&self) -> bool {
        self.source != Source::Empty
    }

    /// 当前内容是缓存还是 server 确认过的。
    pub fn source(&self) -> Source {
        self.source
    }

    /// 整份配置的副本（写缓存用）。
    pub fn snapshot(&self) -> ServerConfig {
        self.config.clone()
    }

    /// 缓存水合：装上缓存里的配置，来源标成 [`Source::Cache`]。
    pub(crate) fn restore(&mut self, config: ServerConfig) {
        self.config = config;
        self.source = Source::Cache;
    }

    /// 应用一项；返回是否要让客户端刷新（`false` = 内容没变）。
    ///
    /// 从缓存转 live 也算「变了」：客户端要在连上后重新按 live 内容做一次副作用
    /// （比如重新探测 agent 能力），不能因为内容相同就跳过。
    pub(crate) fn apply(&mut self, item: ServerConfigItem) -> bool {
        let was_cached = self.source == Source::Cache;
        let changed = match item {
            // 订阅起点 / 重连起点：整份替换。布局与字段都按它重置。
            ServerConfigItem::Snapshot { config } => {
                let changed = !self.is_loaded() || self.config != config;
                self.config = config;
                changed
            }
            // 探测结果：只换 agents，其它配置项不动。
            ServerConfigItem::AgentProviderStatuses { agents } => self.replace_agents(agents),
        };
        self.source = Source::Live;
        changed || was_cached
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
