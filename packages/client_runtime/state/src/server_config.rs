//! server 配置投影：整份 `Snapshot` 建立基准，之后按事件种类替换对应字段。
//!
//! 对齐 t3code 的 `serverConfigProjection.ts`：wire 上没有版本号，新鲜度靠三件事保证——
//! 每条连接的第一项一定是 `Snapshot`、server 侧内容去重（不变不发）、以及这里的
//! 「内容相同就不算变化」（重连时 Snapshot 与随后的事件可能内容一致）。
//!
//! 每个字段有自己的一类事件（agent provider 列表 → `provider_statuses`，
//! 用户设置 → `settings_updated`），结构按「每种独立变化的东西一类事件」摆好：
//! 以后加配置项时，只需要多一个 `apply_*` 分支，不必再动客户端。

use acp_types::AgentDescriptor;
use aacode_contracts::{ServerConfig, ServerConfigItem, ServerSettings};

use crate::Source;

/// 一次 `apply` 带来的变化：客户端据此决定刷新什么（重新拉能力 / 重算默认模型标注）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Changes {
    pub(crate) providers: bool,
    pub(crate) settings: bool,
}

impl Changes {
    pub(crate) fn any(&self) -> bool {
        self.providers || self.settings
    }
}

/// server 配置的本地投影。还没收到 `Snapshot` 时为空。
#[derive(Debug, Default)]
pub struct ServerConfigState {
    config: ServerConfig,
    /// 内容来自哪里：缓存水合后是 [`Source::Cache`]，配置流一到就是 [`Source::Live`]。
    source: Source,
}

impl ServerConfigState {
    pub fn providers(&self) -> &[AgentDescriptor] {
        &self.config.providers
    }

    /// 用户设置里客户端需要看到的那一份（目前只有按 agent 的默认模型）。
    pub fn settings(&self) -> &ServerSettings {
        &self.config.settings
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

    /// 应用一项；返回变化明细（都为空 = 内容没变）。
    ///
    /// 从缓存转 live 也算「变了」：客户端要在连上后重新按 live 内容做一次副作用
    /// （比如重新探测 agent 能力），不能因为内容相同就跳过。
    pub(crate) fn apply(&mut self, item: ServerConfigItem) -> Changes {
        let was_cached = self.source == Source::Cache;
        let mut changes = match item {
            // 订阅起点 / 重连起点：整份替换。布局与字段都按它重置。
            ServerConfigItem::Snapshot { config } => {
                let changes = Changes {
                    providers: !self.is_loaded() || self.config.providers != config.providers,
                    settings: !self.is_loaded() || self.config.settings != config.settings,
                };
                self.config = config;
                changes
            }
            // 探测结果：只换 providers，其它配置项不动。
            ServerConfigItem::ProviderStatuses { providers } => Changes {
                providers: self.replace_providers(providers),
                settings: false,
            },
            // 用户设置：整份覆盖，不动 providers。
            ServerConfigItem::SettingsUpdated { settings } => Changes {
                providers: false,
                settings: self.replace_settings(settings),
            },
        };
        self.source = Source::Live;
        if was_cached {
            // 缓存内容被 live 内容确认：两类副作用都重做一次。
            changes = Changes {
                providers: true,
                settings: true,
            };
        }
        changes
    }

    /// 覆盖 agent provider 列表（一次查询的应答也走这里）。
    pub(crate) fn replace_providers(&mut self, providers: Vec<AgentDescriptor>) -> bool {
        if self.config.providers == providers {
            return false;
        }
        self.config.providers = providers;
        true
    }

    /// 整份覆盖用户设置。
    fn replace_settings(&mut self, settings: ServerSettings) -> bool {
        if self.config.settings == settings {
            return false;
        }
        self.config.settings = settings;
        true
    }
}
