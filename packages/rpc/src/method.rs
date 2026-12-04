//! 方法级类型契约：把「这条方法的请求与应答类型」绑在编译期。
//!
//! 对齐 Effect RPC 的 `Rpc.make`：方法名、请求载荷、应答载荷声明在同一处，调用方写
//! `call::<ThreadSetTitle>(ThreadSetTitleRequest { .. })` 直接拿到 [`ThreadTitleChanged`]，
//! 不必自己拼 [`ClientMethod::ThreadSetTitle`] 再去匹配 [`ResponseValue`] 的某个变体。
//!
//! 实现者是一个零大小标记类型，与 [`ClientMethod`] 的变体一一对应；名字与 wire 上的
//! `method` tag 一致（`ThreadSetTitle` ↔ `thread_set_title`），只用于出错时的文案。
//!
//! 两端各用一半：客户端 [`Method::encode`] 发请求、[`Method::decode`] 解应答；
//! server 用请求载荷直接写 handler，[`Method::encode_response`] 把返回值封回 wire。
//! 请求类型取自 [`ClientMethod`] 变体的字段、应答类型由 `encode_response` 反推，
//! 两边任一处写偏都编译不过。

use aacode_contracts::{
    AgentAddRequest, AgentCapabilities, AgentListSessionsRequest, AgentProviderInstancesSetRequest,
    AuthRequest, AuthResult, CancelRequest, CapabilitiesRequest, ClientMethod, ClientRevokeRequest,
    ClientSummary, ConfigOptionSetRequest, ElicitationDecideRequest, FavoriteModelsSetRequest,
    NewThreadAndPromptRequest, PermissionDecideRequest, Project, ProjectAddRequest,
    ProjectBrowseRequest, ProjectEntries, ProjectRemoveRequest, ProjectUpdateRequest,
    PromptRequest, ResponseResult, ResponseValue, SettingsGetRequest, SettingsSetRequest,
    SubscribeShellRequest, SubscribeThreadRequest, ThreadCloseRequest, ThreadContinueRequest,
    ThreadCreated, ThreadForkRequest, ThreadImportRequest, ThreadNewRequest, ThreadSetTitleRequest,
    ThreadShell, ThreadTitleChanged, UnsubscribeRequest, WorktreeCreateRequest, WorktreeCreated,
};
use acp_types::{AgentDescriptor, DiscoveredAgentSession, ImportedThread};

use crate::Reply;

/// 一个方法的请求 / 应答契约。
pub trait Method {
    /// 请求载荷；无载荷的方法是 `()`。
    type Request;

    /// 应答载荷；只回 `Ack` 的方法是 `()`。
    type Response;

    /// 把请求载荷封成 wire 上的 [`ClientMethod`]。
    fn encode(request: Self::Request) -> ClientMethod;

    /// 把应答载荷封成 wire 上的 [`ResponseResult`]（server 侧一元方法的返回值）。
    ///
    /// 与 [`Method::decode`] 是同一份契约的两端：一个方法若该带载荷，返回值就只能是
    /// [`ResponseValue`] 的对应变体，`Ack` 方法则只能回 [`ResponseResult::Ack`]。
    fn encode_response(response: Self::Response) -> ResponseResult;

    /// 解应答。形状不符（错变体 / 该带载荷却只有 `Ack` / 该 `Ack` 却带了载荷）
    /// 就是两端契约漂移，不是 server 的业务拒绝，所以文案里带上实际收到的内容便于定位。
    fn decode(reply: Reply) -> Result<Self::Response, String>;
}

/// 应答形状不符时的文案：带上实际收到的载荷，序列化失败时退化成占位说明。
fn mismatch(method: &str, reply: Reply) -> String {
    match reply {
        Reply::Ack => format!("{method} 的应答形状不符：收到 Ack（该方法应带载荷）"),
        Reply::Value(value) => format!(
            "{method} 的应答形状不符：收到 {}",
            serde_json::to_string(&value).unwrap_or_else(|_| "<载荷无法序列化>".to_owned())
        ),
    }
}

/// 声明一个「请求带载荷、应答带载荷」的方法：`$variant` 是 [`ResponseValue`] 的变体，
/// 它就是应答载荷类型；请求载荷类型与 [`ClientMethod`] 变体字段一致。
macro_rules! value_method {
    ($($(#[$doc:meta])* $name:ident: $request:ty => $variant:path, $response:ty;)*) => {
        $(
            $(#[$doc])*
            pub struct $name;

            impl Method for $name {
                type Request = $request;
                type Response = $response;

                fn encode(request: $request) -> ClientMethod {
                    ClientMethod::$name(request)
                }

                fn encode_response(response: $response) -> ResponseResult {
                    ResponseResult::Ok {
                        value: $variant(response),
                    }
                }

                fn decode(reply: Reply) -> Result<$response, String> {
                    match reply {
                        Reply::Value($variant(value)) => Ok(value),
                        other => Err(mismatch(stringify!($name), other)),
                    }
                }
            }
        )*
    };
}

/// 声明一个「请求无载荷、应答带载荷」的方法：`Request = ()`。
macro_rules! unit_value_method {
    ($($(#[$doc:meta])* $name:ident => $variant:path, $response:ty;)*) => {
        $(
            $(#[$doc])*
            pub struct $name;

            impl Method for $name {
                type Request = ();
                type Response = $response;

                fn encode(_request: ()) -> ClientMethod {
                    ClientMethod::$name
                }

                fn encode_response(response: $response) -> ResponseResult {
                    ResponseResult::Ok {
                        value: $variant(response),
                    }
                }

                fn decode(reply: Reply) -> Result<$response, String> {
                    match reply {
                        Reply::Value($variant(value)) => Ok(value),
                        other => Err(mismatch(stringify!($name), other)),
                    }
                }
            }
        )*
    };
}

/// 声明一个「请求带载荷、应答只有 `Ack`」的方法。
macro_rules! payload_ack_method {
    ($($(#[$doc:meta])* $name:ident: $request:ty;)*) => {
        $(
            $(#[$doc])*
            pub struct $name;

            impl Method for $name {
                type Request = $request;
                type Response = ();

                fn encode(request: $request) -> ClientMethod {
                    ClientMethod::$name(request)
                }

                fn encode_response(_response: ()) -> ResponseResult {
                    ResponseResult::Ack
                }

                fn decode(reply: Reply) -> Result<(), String> {
                    match reply {
                        Reply::Ack => Ok(()),
                        value => Err(mismatch(stringify!($name), value)),
                    }
                }
            }
        )*
    };
}

/// 声明一个「请求无载荷、应答只有 `Ack`」的方法：`Request = ()`。
macro_rules! ack_method {
    ($($(#[$doc:meta])* $name:ident),* $(,)?) => {
        $(
            $(#[$doc])*
            pub struct $name;

            impl Method for $name {
                type Request = ();
                type Response = ();

                fn encode(_request: ()) -> ClientMethod {
                    ClientMethod::$name
                }

                fn encode_response(_response: ()) -> ResponseResult {
                    ResponseResult::Ack
                }

                fn decode(reply: Reply) -> Result<(), String> {
                    match reply {
                        Reply::Ack => Ok(()),
                        value => Err(mismatch(stringify!($name), value)),
                    }
                }
            }
        )*
    };
}

value_method! {
    /// `ClientMethod::Auth` → 认证结果（凭据 + 客户端身份）。
    Auth: AuthRequest => ResponseValue::Auth, AuthResult;
    /// `ClientMethod::ClientRevoke` → 撤销后的客户端列表。
    ClientRevoke: ClientRevokeRequest => ResponseValue::Clients, Vec<ClientSummary>;
    /// `ClientMethod::Capabilities` → 某 agent 声明的 ACP 能力。
    Capabilities: CapabilitiesRequest => ResponseValue::Capabilities, AgentCapabilities;
    /// `ClientMethod::AgentListSessions` → agent 设备上可导入的会话。
    AgentListSessions: AgentListSessionsRequest => ResponseValue::AgentSessions, Vec<DiscoveredAgentSession>;
    /// `ClientMethod::ThreadNew` → 新建出来的线程（只回发起方）。
    ThreadNew: ThreadNewRequest => ResponseValue::ThreadCreated, ThreadCreated;
    /// `ClientMethod::NewThreadAndPrompt` → 建线程 + 提交首条 prompt 后的线程。
    NewThreadAndPrompt: NewThreadAndPromptRequest => ResponseValue::ThreadCreated, ThreadCreated;
    /// `ClientMethod::ThreadContinue` → 跨 agent 交接出来的新线程（只回发起方）。
    ThreadContinue: ThreadContinueRequest => ResponseValue::ThreadCreated, ThreadCreated;
    /// `ClientMethod::ThreadFork` → 分叉出来的线程（只回发起方）。
    ThreadFork: ThreadForkRequest => ResponseValue::ThreadCreated, ThreadCreated;
    /// `ClientMethod::ThreadImport` → 导入结果（每个 selection 一条）。
    ThreadImport: ThreadImportRequest => ResponseValue::Imported, Vec<ImportedThread>;
    /// `ClientMethod::ProjectBrowse` → 目录条目。
    ProjectBrowse: ProjectBrowseRequest => ResponseValue::ProjectEntries, ProjectEntries;
    /// `ClientMethod::WorktreeCreate` → 新建的工作树项目（只回发起方）。
    WorktreeCreate: WorktreeCreateRequest => ResponseValue::WorktreeCreated, WorktreeCreated;
    /// `ClientMethod::ThreadSetTitle` → agent 规范化后的最终标题。
    ThreadSetTitle: ThreadSetTitleRequest => ResponseValue::ThreadTitleChanged, ThreadTitleChanged;
    /// `ClientMethod::SettingsGet` → 按顶层键稀疏返回的 server 设置。
    SettingsGet: SettingsGetRequest => ResponseValue::Settings, serde_json::Value;
}

unit_value_method! {
    /// `ClientMethod::ClientList` → 已登记的客户端（不含凭据）。
    ClientList => ResponseValue::Clients, Vec<ClientSummary>;
    /// `ClientMethod::AgentList` → 当前 agent 列表的一份拷贝。
    AgentList => ResponseValue::Agents, Vec<AgentDescriptor>;
    /// `ClientMethod::ThreadList` → 全部线程壳。
    ThreadList => ResponseValue::Threads, Vec<ThreadShell>;
    /// `ClientMethod::ProjectList` → 项目列表（含仓库摘要）。
    ProjectList => ResponseValue::Projects, Vec<Project>;
}

payload_ack_method! {
    /// `ClientMethod::SubscribeShell`：订阅后内容走流，应答只表示「已订阅」。
    SubscribeShell: SubscribeShellRequest;
    /// `ClientMethod::SubscribeThread`：同上。
    SubscribeThread: SubscribeThreadRequest;
    /// `ClientMethod::Unsubscribe`。
    Unsubscribe: UnsubscribeRequest;
    /// `ClientMethod::AgentAdd`：新增 agent，状态变化走配置流。
    AgentAdd: AgentAddRequest;
    /// `ClientMethod::AgentProviderInstancesSet`。
    AgentProviderInstancesSet: AgentProviderInstancesSetRequest;
    /// `ClientMethod::FavoriteModelsSet`：收藏整体写回，结果走 `settings_updated`。
    FavoriteModelsSet: FavoriteModelsSetRequest;
    /// `ClientMethod::SettingsSet`：通用 server 设置 patch，结果走 `settings_updated`。
    SettingsSet: SettingsSetRequest;
    /// `ClientMethod::ProjectAdd`：项目变化走壳流。
    ProjectAdd: ProjectAddRequest;
    /// `ClientMethod::ProjectUpdate`。
    ProjectUpdate: ProjectUpdateRequest;
    /// `ClientMethod::ProjectRemove`。
    ProjectRemove: ProjectRemoveRequest;
    /// `ClientMethod::Prompt`：条目与回合事件走线程流。
    Prompt: PromptRequest;
    /// `ClientMethod::ThreadClose`。
    ThreadClose: ThreadCloseRequest;
    /// `ClientMethod::ConfigOptionSet`。
    ConfigOptionSet: ConfigOptionSetRequest;
    /// `ClientMethod::Cancel`。
    Cancel: CancelRequest;
    /// `ClientMethod::PermissionDecide`。
    PermissionDecide: PermissionDecideRequest;
    /// `ClientMethod::ElicitationDecide`。
    ElicitationDecide: ElicitationDecideRequest;
}

ack_method! {
    /// `ClientMethod::SubscribeServerConfig`：订阅后内容走配置流。
    SubscribeServerConfig,
}

#[cfg(test)]
mod tests {
    use super::*;
    use aacode_contracts::ThreadTitleChanged;

    fn renamed() -> ThreadTitleChanged {
        ThreadTitleChanged {
            thread_id: "t1".to_owned(),
            title: "新标题".to_owned(),
        }
    }

    /// 请求载荷封成对应的 `ClientMethod` 变体（wire 上就是那条方法）。
    #[test]
    fn encodes_request_into_variant() {
        let method = ThreadSetTitle::encode(ThreadSetTitleRequest {
            thread_id: "t1".to_owned(),
            title: "新标题".to_owned(),
        });
        match method {
            ClientMethod::ThreadSetTitle(request) => {
                assert_eq!(request.thread_id, "t1");
                assert_eq!(request.title, "新标题");
            }
            other => panic!("应封成 ThreadSetTitle：{other:?}"),
        }
    }

    /// 有载荷的方法：形状对就解出载荷本身。
    #[test]
    fn decodes_matching_variant() {
        let reply = Reply::Value(ResponseValue::ThreadTitleChanged(renamed()));
        let decoded = ThreadSetTitle::decode(reply).expect("形状对就应解出");
        assert_eq!(decoded.thread_id, "t1");
        assert_eq!(decoded.title, "新标题");
    }

    /// 有载荷的方法：错变体与 `Ack` 都是契约漂移，不是业务拒绝。
    #[test]
    fn rejects_wrong_shape() {
        let wrong = ThreadSetTitle::decode(Reply::Value(ResponseValue::Threads(Vec::new())))
            .expect_err("错变体应报错");
        assert!(wrong.contains("ThreadSetTitle"), "{wrong}");

        let ack = ThreadSetTitle::decode(Reply::Ack).expect_err("Ack 应报错");
        assert!(ack.contains("Ack"), "{ack}");
    }

    /// 有载荷的方法：`encode_response` 封回同一个变体，与 `decode` 互逆。
    #[test]
    fn encodes_response_into_variant() {
        let encoded = ThreadSetTitle::encode_response(renamed());
        let ResponseResult::Ok { value } = encoded else {
            panic!("应封成 Ok：{encoded:?}");
        };
        let decoded = ThreadSetTitle::decode(Reply::Value(value)).expect("应与 decode 互逆");
        assert_eq!(decoded.thread_id, "t1");
        assert_eq!(decoded.title, "新标题");
    }

    /// 只回 `Ack` 的方法：`encode_response` 只能是 `Ack`。
    #[test]
    fn ack_method_encodes_ack() {
        assert!(matches!(Unsubscribe::encode_response(()), ResponseResult::Ack));
    }

    /// 只回 `Ack` 的方法：`Ack` 成功，带载荷算漂移。
    #[test]
    fn ack_method_requires_ack() {
        assert!(Unsubscribe::decode(Reply::Ack).is_ok());
        let value = Unsubscribe::decode(Reply::Value(ResponseValue::Threads(Vec::new())))
            .expect_err("带载荷应报错");
        assert!(value.contains("Unsubscribe"), "{value}");
    }

    /// 认证方法同样按变体解，`AuthResult` 是协议原生结构。
    #[test]
    fn decodes_auth() {
        let reply = Reply::Value(ResponseValue::Auth(AuthResult {
            ok: true,
            reason: None,
            client_id: Some("c1".to_owned()),
            client_token: None,
            default_cwd: "/tmp".to_owned(),
        }));
        assert_eq!(
            Auth::decode(reply)
                .expect("形状对就应解出")
                .client_id
                .as_deref(),
            Some("c1")
        );
    }
}
