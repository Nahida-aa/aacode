//! agent 探测结果与能力视图：initialize / session-new 响应原文 + 派生能力。
//!
//! 这里只做「读协议原生字段」的薄封装，不复制能力布尔位——协议升级自动跟进。

use crate::ModelSelect;

/// 一次 probe 拿到的 initialize 响应原文，按协议版本区分。
/// 显式 tag 而非 untagged：v1/v2 的 InitializeResponse 字段高度重叠，
/// untagged 会误判版本；V1/V2 变体直接保留协议原生类型，协议升级自动跟进。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AcpInitializeResponse {
    V1(crate::V1InitializeResponse),
    V2(crate::V2InitializeResponse),
}

/// 一次 probe 拿到的 session/new 响应。
///
/// 用自定义结构而不是协议 typed 类型：协议 crate 的 `NewSessionResponse`
/// 没有 `#[serde(flatten)]`，会静默丢弃 agent 的私有扩展字段（如 codebuddy
/// 顶层返回的 `models.availableModels`，含每个模型的 `_meta`/`effortOptions`）。
/// 这里把标准字段显式列出，其余全部收进 `extra` 原样保留。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSessionResponse {
    /// session id（v1/v2 都是顶层 `sessionId`）。
    pub session_id: String,
    /// ACP `_meta`（标准字段）。
    #[serde(default, rename = "_meta")]
    pub meta: Option<crate::Meta>,
    /// 其余字段原样保留：`modes` / `configOptions` / `availableCommands`，
    /// 以及 agent 私有扩展（如 codebuddy 的 `models`）。
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for NewSessionResponse {
    fn default() -> Self {
        Self {
            session_id: String::new(),
            meta: None,
            extra: serde_json::Map::new(),
        }
    }
}

/// session 级能力视图：只持有 initialize 响应引用，直接读协议原生字段。
#[derive(Debug, Clone, Copy)]
pub struct AcpSessionCapabilitiesView<'a>(&'a AcpInitializeResponse);

impl AcpSessionCapabilitiesView<'_> {
    /// `session/load`：v1 读顶层 `loadSession` bool；v2 以 `capabilities.session` 存在为准。
    pub fn load(self) -> bool {
        match self.0 {
            AcpInitializeResponse::V1(init) => init.agent_capabilities.load_session,
            AcpInitializeResponse::V2(init) => init.capabilities.session.is_some(),
        }
    }

    /// `session/list`：v1 读 `sessionCapabilities.list`；v2 属 session baseline。
    pub fn list(self) -> bool {
        match self.0 {
            AcpInitializeResponse::V1(init) => init.agent_capabilities.session_capabilities.list.is_some(),
            AcpInitializeResponse::V2(init) => init.capabilities.session.is_some(),
        }
    }

    /// `session/resume`：v1 读 `sessionCapabilities.resume`；v2 属 session baseline。
    pub fn resume(self) -> bool {
        match self.0 {
            AcpInitializeResponse::V1(init) => init.agent_capabilities.session_capabilities.resume.is_some(),
            AcpInitializeResponse::V2(init) => init.capabilities.session.is_some(),
        }
    }

    /// `session/close`：v1 读 `sessionCapabilities.close`；v2 属 session baseline。
    pub fn close(self) -> bool {
        match self.0 {
            AcpInitializeResponse::V1(init) => init.agent_capabilities.session_capabilities.close.is_some(),
            AcpInitializeResponse::V2(init) => init.capabilities.session.is_some(),
        }
    }

    /// `session/delete`：v1/v2 均读各自的 `delete` 子能力。
    pub fn delete(self) -> bool {
        match self.0 {
            AcpInitializeResponse::V1(init) => init.agent_capabilities.session_capabilities.delete.is_some(),
            AcpInitializeResponse::V2(init) => init
                .capabilities
                .session
                .as_ref()
                .is_some_and(|session| session.delete.is_some()),
        }
    }

    /// `session/fork`：v1/v2 均读各自的 `fork` 子能力（unstable）。
    pub fn fork(self) -> bool {
        match self.0 {
            AcpInitializeResponse::V1(init) => init.agent_capabilities.session_capabilities.fork.is_some(),
            AcpInitializeResponse::V2(init) => init
                .capabilities
                .session
                .as_ref()
                .is_some_and(|session| session.fork.is_some()),
        }
    }

    /// `session/set_title`：v2 读 `SessionCapabilities.title`（Some 即支持）；v1 无此能力。
    pub fn set_title(self) -> bool {
        match self.0 {
            AcpInitializeResponse::V1(_) => false,
            AcpInitializeResponse::V2(init) => init
                .capabilities
                .session
                .as_ref()
                .is_some_and(|session| session.title.is_some()),
        }
    }
}

/// agent 级能力视图：只持有 initialize 响应引用，直接读协议原生字段。
#[derive(Debug, Clone, Copy)]
pub struct AcpAgentCapabilitiesView<'a>(&'a AcpInitializeResponse);

impl<'a> AcpAgentCapabilitiesView<'a> {
    /// 协议原生的 `_meta`（v1/v2 `AgentCapabilities.meta` 同型，均为 `serde_json::Map`）。
    pub fn meta(self) -> Option<&'a crate::Meta> {
        match self.0 {
            AcpInitializeResponse::V1(init) => init.agent_capabilities.meta.as_ref(),
            AcpInitializeResponse::V2(init) => init.capabilities.meta.as_ref(),
        }
    }

    /// 协议原生的 providers 能力声明（v2 `AgentCapabilities.providers`，unstable；v1 返回 None）。
    pub fn providers(self) -> Option<&'a crate::V2ProvidersCapabilities> {
        match self.0 {
            AcpInitializeResponse::V1(_) => None,
            AcpInitializeResponse::V2(init) => init.capabilities.providers.as_ref(),
        }
    }

    /// session 相关能力（load/list/resume/close/delete/fork）。
    pub fn session(self) -> AcpSessionCapabilitiesView<'a> {
        AcpSessionCapabilitiesView(self.0)
    }
}

impl AcpInitializeResponse {
    /// agent 级能力入口（providers、session 等）。
    pub fn capabilities(&self) -> AcpAgentCapabilitiesView<'_> {
        AcpAgentCapabilitiesView(self)
    }

    /// 本次 probe 协商到的协议版本（直接读 initialize 响应原生字段）。
    pub fn protocol_version(&self) -> crate::ProtocolVersion {
        match self {
            Self::V1(init) => init.protocol_version,
            Self::V2(init) => init.protocol_version,
        }
    }

    /// agent 自报版本（v1 `agentInfo.version`，v2 `info.version`；v1 缺省时为 None）。
    pub fn agent_version(&self) -> Option<&str> {
        match self {
            Self::V1(init) => init.agent_info.as_ref().map(|info| info.version.as_str()),
            Self::V2(init) => Some(init.info.version.as_str()),
        }
    }
}

/// 一次 probe 的配置/目录结果（对应 T3 AcpRegistryProbeResult 中有协议意义的部分）。
///
/// `models` 来自一次探测 session 的 configOptions（category="model"），
/// 为空表示 agent 没声明模型选择，不代表没有模型。
/// `models_discovered_from_select` 标记模型列表是否来自 configOptions 的 model select。
/// `model_options` 是每个模型各自的 config options（如 thought_level）：
/// agent 只上报当前模型的选项，所以要逐个切换读取；与模型列表分开存储，
/// 因为两者可能独立成功/失败（对齐 t3code 的 inventory/modelOptions 拆分）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AcpProbeResult {
    /// initialize 响应原文（ACP 原生类型，保真；协议升级自动跟进）。
    /// 这是能力的唯一来源：布尔能力位通过 `AcpInitializeResponse` 上的 helper 读取。
    /// V1/V2 显式区分；initialize 探测失败时整个 probe 失败，故此处必填。
    pub initialize_response: crate::AcpInitializeResponse,
    #[serde(default)]
    pub models: ModelSelect,
    /// 模型列表是否来自 configOptions 的 model select。
    #[serde(default)]
    pub models_discovered_from_select: bool,
    /// model id → 该模型专属的 config options。
    #[serde(default)]
    pub model_options: std::collections::BTreeMap<String, Vec<crate::ConfigOption>>,
    /// 探测 session 期间收到的 available_commands_update 里的 commands（ACP 原生类型）。
    /// 只记录协议原始列表，不按 `$` 前缀等私有约定拆分 slash commands / skills。
    #[serde(default)]
    pub available_commands: Vec<crate::V2AvailableCommand>,
    /// session/new 响应原文（raw JSON，保留 agent 私有扩展字段）。
    #[serde(default)]
    pub new_session_response: crate::NewSessionResponse,
}

impl Default for AcpProbeResult {
    fn default() -> Self {
        Self {
            // 真实结果由 probe 写入 initialize 原文；这里的占位仅满足 `..Default::default()`
            // 先填其余字段、随后覆盖 `initialize_response` 的写法。
            initialize_response: crate::AcpInitializeResponse::V2(
                crate::V2InitializeResponse::new(
                    crate::ProtocolVersion::V2,
                    crate::V2Implementation::new("unknown", "unknown"),
                ),
            ),
            models: ModelSelect::default(),
            models_discovered_from_select: false,
            model_options: std::collections::BTreeMap::new(),
            available_commands: Vec::new(),
            new_session_response: crate::NewSessionResponse::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_unknown_extension_fields() {
        let raw = serde_json::json!({
            "sessionId": "s-1",
            "models": { "availableModels": [{ "modelId": "hy4std", "_meta": { "effortOptions": [] } }] },
        });
        let parsed: NewSessionResponse = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(parsed.session_id, "s-1");
        assert!(parsed.extra.contains_key("models"), "未知扩展字段应保留");
        let json = serde_json::to_value(&parsed).unwrap();
        assert_eq!(json["models"][0], raw["models"][0], "round-trip 保真");
    }

    #[test]
    fn probe_result_default_has_new_session_response() {
        let result = AcpProbeResult::default();
        assert_eq!(result.new_session_response, NewSessionResponse::default());
    }
}
