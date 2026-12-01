//! server 配置投影：当前只有 agent 列表。
//!
//! 这条流是**整份覆盖**的：没有序号、没有重放，每次推的都是完整状态（对齐 t3code 的
//! `subscribeServerConfig`）。客户端唯一要判断的是 `revision`——比已收到的更旧的一版
//! 直接丢掉，否则刷新与订阅的推送可能乱序落地。
//!
//! server 重启后 revision 从头开始，所以重连时必须 [`ServerConfigState::reset`]，
//! 否则新的（更小的）版本号会被当成过期数据。

use acp_types::AgentDescriptor;
use aacode_contracts::{AgentsSnapshot, ServerConfigItem};

/// agent 列表的本地投影。
#[derive(Debug, Default)]
pub struct ServerConfigState {
    revision: u64,
    agents: Vec<AgentDescriptor>,
}

impl ServerConfigState {
    pub fn agents(&self) -> &[AgentDescriptor] {
        &self.agents
    }

    /// 已收到的最高版本号（测试与展示用）。
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// 重连时调用：server 可能重启过，版本号会从更小的值重新开始。
    pub fn reset(&mut self) {
        self.revision = 0;
        self.agents.clear();
    }

    /// 应用一项；返回是否采纳。
    pub(crate) fn apply(&mut self, item: ServerConfigItem) -> bool {
        match item {
            ServerConfigItem::Configured { agents } => self.apply_snapshot(agents),
        }
    }

    /// 应用一版完整状态；重复的版本号也丢弃（内容不会变，没必要让 UI 重新渲染）。
    pub(crate) fn apply_snapshot(&mut self, snapshot: AgentsSnapshot) -> bool {
        if snapshot.revision <= self.revision {
            return false;
        }
        self.revision = snapshot.revision;
        self.agents = snapshot.agents;
        true
    }
}
