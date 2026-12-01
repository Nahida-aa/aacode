//! 方法级类型契约：把「这条方法回来的是哪个应答」绑在编译期。
//!
//! 对齐 Effect RPC 的 `Rpc.make`：方法名与应答类型声明在同一处，调用方写
//! `call::<ThreadSetTitle>(...)` 直接拿到 [`ThreadTitleChanged`]，不必再去匹配
//! [`ResponseValue`] 的某个变体。**payload 仍由 `ClientMethod` 承载**（变体字段
//! 本身就是类型检查），所以这里只类型化应答侧，wire 协议不变。
//!
//! 实现者是一个零大小标记类型，与 `ClientMethod` 的变体一一对应；名字与 wire 上的
//! `method` tag 一致（`ThreadSetTitle` ↔ `thread_set_title`），只用于出错时的文案。

use aacode_contracts::{
    AgentCapabilities, AuthResult, ClientSummary, Project, ProjectEntries, ResponseValue,
    ThreadCreated, ThreadShell, ThreadTitleChanged, WorktreeCreated,
};
use acp_types::{AgentDescriptor, DiscoveredAgentSession, ImportedThread};

use crate::Reply;

/// 一个方法的应答契约。
pub trait Method {
    /// 应答载荷；只回 `Ack` 的方法用 `()`。
    type Response;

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

/// 声明一个「有载荷」的方法：`$variant` 是 [`ResponseValue`] 的变体，它就是载荷类型。
macro_rules! value_method {
    ($($(#[$doc:meta])* $name:ident => $variant:path, $response:ty;)*) => {
        $(
            $(#[$doc])*
            pub struct $name;

            impl Method for $name {
                type Response = $response;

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

/// 声明一个只回 `Ack` 的方法：成功应答没有载荷，`type Response = ()`。
macro_rules! ack_method {
    ($($(#[$doc:meta])* $name:ident),* $(,)?) => {
        $(
            $(#[$doc])*
            pub struct $name;

            impl Method for $name {
                type Response = ();

                fn decode(reply: Reply) -> Result<(), String> {
                    match reply {
                        Reply::Ack => Ok(()),
                        Reply::Value(value) => Err(mismatch(stringify!($name), Reply::Value(value))),
                    }
                }
            }
        )*
    };
}

value_method! {
    /// `ClientMethod::Auth` → 认证结果（凭据 + 客户端身份）。
    Auth => ResponseValue::Auth, AuthResult;
    /// `ClientMethod::ClientList` → 已登记的客户端（不含凭据）。
    ClientList => ResponseValue::Clients, Vec<ClientSummary>;
    /// `ClientMethod::ClientRevoke` → 撤销后的客户端列表。
    ClientRevoke => ResponseValue::Clients, Vec<ClientSummary>;
    /// `ClientMethod::AgentList` → 当前 agent 列表的一份拷贝。
    AgentList => ResponseValue::Agents, Vec<AgentDescriptor>;
    /// `ClientMethod::Capabilities` → 某 agent 声明的 ACP 能力。
    Capabilities => ResponseValue::Capabilities, AgentCapabilities;
    /// `ClientMethod::AgentListSessions` → agent 设备上可导入的会话。
    AgentListSessions => ResponseValue::AgentSessions, Vec<DiscoveredAgentSession>;
    /// `ClientMethod::ThreadList` → 全部线程壳。
    ThreadList => ResponseValue::Threads, Vec<ThreadShell>;
    /// `ClientMethod::ThreadNew` → 新建出来的线程（只回发起方）。
    ThreadNew => ResponseValue::ThreadCreated, ThreadCreated;
    /// `ClientMethod::ThreadFork` → 分叉出来的线程（只回发起方）。
    ThreadFork => ResponseValue::ThreadCreated, ThreadCreated;
    /// `ClientMethod::ThreadImport` → 导入结果（每个 selection 一条）。
    ThreadImport => ResponseValue::Imported, Vec<ImportedThread>;
    /// `ClientMethod::ProjectList` → 项目列表（含仓库摘要）。
    ProjectList => ResponseValue::Projects, Vec<Project>;
    /// `ClientMethod::ProjectBrowse` → 目录条目。
    ProjectBrowse => ResponseValue::ProjectEntries, ProjectEntries;
    /// `ClientMethod::WorktreeCreate` → 新建的工作树项目（只回发起方）。
    WorktreeCreate => ResponseValue::WorktreeCreated, WorktreeCreated;
    /// `ClientMethod::ThreadSetTitle` → agent 规范化后的最终标题。
    ThreadSetTitle => ResponseValue::ThreadTitleChanged, ThreadTitleChanged;
}

ack_method! {
    /// `ClientMethod::SubscribeShell`：订阅后内容走流，应答只表示「已订阅」。
    SubscribeShell,
    /// `ClientMethod::SubscribeThread`：同上。
    SubscribeThread,
    /// `ClientMethod::SubscribeServerConfig`：同上。
    SubscribeServerConfig,
    /// `ClientMethod::Unsubscribe`。
    Unsubscribe,
    /// `ClientMethod::AgentAdd`：新增 agent，状态变化走配置流。
    AgentAdd,
    /// `ClientMethod::AgentProviderInstancesSet`。
    AgentProviderInstancesSet,
    /// `ClientMethod::ProjectAdd`：项目变化走壳流。
    ProjectAdd,
    /// `ClientMethod::ProjectUpdate`。
    ProjectUpdate,
    /// `ClientMethod::ProjectRemove`。
    ProjectRemove,
    /// `ClientMethod::Prompt`：条目与回合事件走线程流。
    Prompt,
    /// `ClientMethod::ThreadClose`。
    ThreadClose,
    /// `ClientMethod::ConfigOptionSet`。
    ConfigOptionSet,
    /// `ClientMethod::Cancel`。
    Cancel,
    /// `ClientMethod::PermissionDecide`。
    PermissionDecide,
    /// `ClientMethod::ElicitationDecide`。
    ElicitationDecide,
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
