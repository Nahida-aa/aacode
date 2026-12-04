//! ACP agent provider 实例（`settings.jsonc` 的 `agent_provider_instances` 段）与解析。
//!
//! 两种来源，对齐 t3code 的 `provider-acp-registry`：
//! - `local`：本机可执行文件，未在 ACP Registry 登记的自定义 agent；
//! - `registry`：ACP Registry 登记的 agent，按 npx / uvx 分发启动
//!   （`command` 可覆盖可执行文件，args / env 仍取 registry 的）。
//!
//! 解析结果：展示投影 [`acp_types::AgentProvider`] + server 内部启动规格
//! [`acp_types::ResolvedAgent`]；server 不按 agent 名写分支。

mod config;
mod registry;
mod resolve;

pub use config::{
    SECTION, discover_local, find_in_path, load_instances, save_instances, settings_path,
    validate_instances,
};
pub use registry::{
    DEFAULT_REGISTRY_URL, RegistryAgent, RegistryDistribution, RegistryIndex, RegistryPackage,
    load_cached_index, load_index,
};
pub use resolve::resolve;
