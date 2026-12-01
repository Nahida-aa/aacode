//! 方法级类型契约：把「这条方法回来的是哪个应答」绑在编译期。
//!
//! 对齐 Effect RPC 的 `Rpc.make`：方法名与应答类型声明在同一处，调用方写
//! `call::<ThreadSetTitle>(...)` 直接拿到 `ThreadTitleChanged`，不必再去匹配
//! [`ResponseValue`] 的某个变体。**payload 仍由 `ClientMethod` 承载**（变体字段
//! 本身就是类型检查），所以这里只类型化应答侧，wire 协议不变。
//!
//! 实现者是一个零大小标记类型，与 `ClientMethod` 的变体一一对应。

use aacode_contracts::{AuthResult, ResponseValue, ThreadTitleChanged};

use crate::Reply;

/// 一个方法的应答契约。
pub trait Method {
    /// 应答载荷；只回 `Ack` 的方法用 `()`。
    type Response;

    /// 解应答。形状不符（错变体 / 该带载荷却只有 `Ack`）就是两端契约漂移，
    /// 不是 server 的业务拒绝，所以文案里带上实际收到的内容便于定位。
    fn decode(reply: Reply) -> Result<Self::Response, String>;
}

/// 应答形状不符时的文案：带上实际收到的载荷，序列化失败时退化成占位说明。
fn mismatch(method: &str, reply: Reply) -> String {
    match reply {
        Reply::Ack => format!("{method} 的应答形状不符：收到 Ack（该方法应带载荷）"),
        Reply::Value(value) => {
            let actual = serde_json::to_string(&value)
                .unwrap_or_else(|_| "<载荷无法序列化>".to_owned());
            format!("{method} 的应答形状不符：收到 {actual}")
        }
    }
}

/// `ClientMethod::Auth` → [`AuthResult`]。
pub struct Auth;

impl Method for Auth {
    type Response = AuthResult;

    fn decode(reply: Reply) -> Result<Self::Response, String> {
        match reply {
            Reply::Value(ResponseValue::Auth(result)) => Ok(result),
            other => Err(mismatch("Auth", other)),
        }
    }
}

/// `ClientMethod::ThreadSetTitle` → [`ThreadTitleChanged`]。
pub struct ThreadSetTitle;

impl Method for ThreadSetTitle {
    type Response = ThreadTitleChanged;

    fn decode(reply: Reply) -> Result<Self::Response, String> {
        match reply {
            Reply::Value(ResponseValue::ThreadTitleChanged(changed)) => Ok(changed),
            other => Err(mismatch("ThreadSetTitle", other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aacode_contracts::ThreadTitleStatus;

    fn changed() -> ThreadTitleChanged {
        ThreadTitleChanged {
            thread_id: "t1".to_owned(),
            title: "新标题".to_owned(),
            status: ThreadTitleStatus::Applied,
        }
    }

    /// 形状对：解出载荷本身。
    #[test]
    fn decodes_matching_variant() {
        let reply = Reply::Value(ResponseValue::ThreadTitleChanged(changed()));
        let decoded = ThreadSetTitle::decode(reply).expect("形状对就应解出");
        assert_eq!(decoded.thread_id, "t1");
        assert_eq!(decoded.title, "新标题");
        assert_eq!(decoded.status, ThreadTitleStatus::Applied);
    }

    /// 形状不对：错变体与 `Ack` 都是契约漂移，不是业务拒绝。
    #[test]
    fn rejects_wrong_shape() {
        let wrong = ThreadSetTitle::decode(Reply::Value(ResponseValue::Threads(Vec::new())))
            .expect_err("错变体应报错");
        assert!(wrong.contains("ThreadSetTitle"), "{wrong}");

        let ack = ThreadSetTitle::decode(Reply::Ack).expect_err("Ack 应报错");
        assert!(ack.contains("Ack"), "{ack}");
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
            Auth::decode(reply).expect("形状对就应解出").client_id.as_deref(),
            Some("c1")
        );
    }
}
