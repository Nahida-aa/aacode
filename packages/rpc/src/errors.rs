//! 按方法绑定的失败类型（对齐 Effect RPC 的 `Rpc.make({ error })`）。
//!
//! wire 上仍是一个扁平标记的 [`ResponseError`]（每个失败一个 `kind`），但每个方法
//! 在编译期声明自己可能返回的那一组：server 的 handler 只能返回 `Self::Error`，
//! 客户端 `call::<M>` 也按同一契约解出类型化失败。
//!
//! 框架级失败（未认证 / 被中断 / 契约漂移）**不属于任何方法**，由调用链单独表达
//! （[`CallError::Server`] / [`RequestError`]），不会被塞进方法的错误集合。
//!
//! 错误类型按**领域**分组（线程 / 项目 / 通用拒绝），与 server 的 `domains` 模块
//! 对齐；同一领域的方法共用一份枚举，不按方法各抄一份。

use aacode_contracts::{ResourceKind, ResponseError};

use crate::RequestError;

/// 一个方法可能返回的错误集合。
pub trait MethodError: Clone + std::fmt::Debug + PartialEq + Eq {
    /// 封成 wire 上的扁平错误。
    fn into_response_error(self) -> ResponseError;

    /// 解 wire 错误；不属于该方法集合的错误原样返回（框架级 / 契约漂移）。
    fn from_response_error(error: ResponseError) -> Result<Self, ResponseError>;

    /// 给人看的文案（与 wire 错误同一份文案，供客户端直接展示）。
    fn message(&self) -> String {
        self.clone().into_response_error().message()
    }
}

/// 不会失败的方法（只回 `Ok` / `Ack`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Never {}

impl MethodError for Never {
    fn into_response_error(self) -> ResponseError {
        match self {}
    }

    fn from_response_error(error: ResponseError) -> Result<Self, ResponseError> {
        Err(error)
    }
}

/// 业务层拒绝：server 给了理由（路径不存在、重名、写配置失败、能力探测失败等）。
///
/// agent / 客户端登记表 / 设置这些方法的失败只有这一种，不必各开一个枚举。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedError {
    pub detail: String,
}

impl RejectedError {
    pub fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }
}

impl MethodError for RejectedError {
    fn into_response_error(self) -> ResponseError {
        ResponseError::Rejected {
            detail: self.detail,
        }
    }

    fn from_response_error(error: ResponseError) -> Result<Self, ResponseError> {
        match error {
            ResponseError::Rejected { detail } => Ok(Self { detail }),
            other => Err(other),
        }
    }
}

/// 线程域方法的失败（新建 / 交接 / 分叉 / 导入 / 改名 / 订阅）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadError {
    /// 目标线程不存在（改名 / 交接 / 分叉 / 订阅的父线程）。
    ThreadNotFound { id: String },
    /// 新建线程时项目不存在。
    ProjectNotFound { id: String },
    /// 当前能力 / 状态不支持（agent 没声明 fork、会话还没连上等）。
    Unsupported { detail: String },
    /// server 拒绝执行。
    Rejected { detail: String },
    /// 请求参数不成立（模型不在可选列表、选择不属于该线程的 agent 等）。
    InvalidParams { detail: String },
    /// 改名被 agent 拒绝，乐观写入已回滚；`title` 是回滚后的值。
    TitleRolledBack { title: String },
    /// server 内部不一致（建完线程却读不到元信息等）。
    Internal { detail: String },
}

impl ThreadError {
    pub fn thread_not_found(id: impl Into<String>) -> Self {
        Self::ThreadNotFound { id: id.into() }
    }

    pub fn project_not_found(id: impl Into<String>) -> Self {
        Self::ProjectNotFound { id: id.into() }
    }

    pub fn unsupported(detail: impl Into<String>) -> Self {
        Self::Unsupported {
            detail: detail.into(),
        }
    }

    pub fn rejected(detail: impl Into<String>) -> Self {
        Self::Rejected {
            detail: detail.into(),
        }
    }

    pub fn invalid_params(detail: impl Into<String>) -> Self {
        Self::InvalidParams {
            detail: detail.into(),
        }
    }

    pub fn internal(detail: impl Into<String>) -> Self {
        Self::Internal {
            detail: detail.into(),
        }
    }
}

impl MethodError for ThreadError {
    fn into_response_error(self) -> ResponseError {
        match self {
            Self::ThreadNotFound { id } => ResponseError::NotFound {
                resource: ResourceKind::Thread,
                id,
            },
            Self::ProjectNotFound { id } => ResponseError::NotFound {
                resource: ResourceKind::Project,
                id,
            },
            Self::Unsupported { detail } => ResponseError::Unsupported { detail },
            Self::Rejected { detail } => ResponseError::Rejected { detail },
            Self::InvalidParams { detail } => ResponseError::InvalidParams { detail },
            Self::TitleRolledBack { title } => ResponseError::TitleRolledBack { title },
            Self::Internal { detail } => ResponseError::Internal { detail },
        }
    }

    fn from_response_error(error: ResponseError) -> Result<Self, ResponseError> {
        Ok(match error {
            ResponseError::NotFound {
                resource: ResourceKind::Thread,
                id,
            } => Self::ThreadNotFound { id },
            ResponseError::NotFound {
                resource: ResourceKind::Project,
                id,
            } => Self::ProjectNotFound { id },
            ResponseError::Unsupported { detail } => Self::Unsupported { detail },
            ResponseError::Rejected { detail } => Self::Rejected { detail },
            ResponseError::InvalidParams { detail } => Self::InvalidParams { detail },
            ResponseError::TitleRolledBack { title } => Self::TitleRolledBack { title },
            ResponseError::Internal { detail } => Self::Internal { detail },
            other => return Err(other),
        })
    }
}

/// 项目域方法的失败（增删改、目录浏览、worktree）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectError {
    /// 目标项目不存在（新建 worktree 的来源）。
    ProjectNotFound { id: String },
    /// server 拒绝执行。
    Rejected { detail: String },
}

impl ProjectError {
    pub fn project_not_found(id: impl Into<String>) -> Self {
        Self::ProjectNotFound { id: id.into() }
    }

    pub fn rejected(detail: impl Into<String>) -> Self {
        Self::Rejected {
            detail: detail.into(),
        }
    }
}

impl MethodError for ProjectError {
    fn into_response_error(self) -> ResponseError {
        match self {
            Self::ProjectNotFound { id } => ResponseError::NotFound {
                resource: ResourceKind::Project,
                id,
            },
            Self::Rejected { detail } => ResponseError::Rejected { detail },
        }
    }

    fn from_response_error(error: ResponseError) -> Result<Self, ResponseError> {
        Ok(match error {
            ResponseError::NotFound {
                resource: ResourceKind::Project,
                id,
            } => Self::ProjectNotFound { id },
            ResponseError::Rejected { detail } => Self::Rejected { detail },
            other => return Err(other),
        })
    }
}

/// 类型化调用的失败：请求本身没完成，或 server 按方法契约拒绝。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError<E> {
    /// 连接关闭 / 超时 / 应答形状不符：请求没有得到可信的应答。
    Request(RequestError),
    /// server 按方法契约拒绝（[`MethodError`] 那组）。
    Rejected(E),
    /// 不属于该方法集合的错误：框架级（未认证 / 被中断）或两端契约漂移。
    Server(ResponseError),
}

impl<E: MethodError> std::fmt::Display for CallError<E> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Request(error) => error.fmt(formatter),
            Self::Rejected(error) => write!(formatter, "server 拒绝: {}", error.message()),
            Self::Server(error) => write!(formatter, "server 错误: {error}"),
        }
    }
}

impl<E: MethodError + 'static> std::error::Error for CallError<E> {}

#[cfg(test)]
mod tests {
    use super::*;

    /// 领域错误与 wire 错误互逆；不属于该领域的分类原样返回。
    #[test]
    fn thread_error_round_trips_within_its_kinds() {
        let errors = [
            ThreadError::thread_not_found("t1"),
            ThreadError::project_not_found("p1"),
            ThreadError::unsupported("没能力"),
            ThreadError::rejected("重名"),
            ThreadError::TitleRolledBack {
                title: "旧标题".to_owned(),
            },
            ThreadError::internal("坏了"),
        ];
        for error in errors {
            let wire = error.clone().into_response_error();
            assert_eq!(
                ThreadError::from_response_error(wire).expect("属于线程域"),
                error
            );
        }

        // agent / client 的 NotFound 不在线程域里。
        let other = ResponseError::NotFound {
            resource: ResourceKind::Agent,
            id: "a1".to_owned(),
        };
        assert_eq!(
            ThreadError::from_response_error(other.clone()),
            Err(other)
        );
    }

    /// 只允许「拒绝」的方法不接受其它分类。
    #[test]
    fn rejected_error_rejects_other_kinds() {
        assert_eq!(
            RejectedError::from_response_error(ResponseError::rejected("路径不存在"))
                .expect("rejected 属于该集合"),
            RejectedError::new("路径不存在")
        );
        assert!(
            RejectedError::from_response_error(ResponseError::Internal {
                detail: "坏了".to_owned()
            })
            .is_err()
        );
    }

    /// 不会失败的方法：任何错误都不属于它。
    #[test]
    fn never_fails_for_every_kind() {
        assert!(Never::from_response_error(ResponseError::Unauthenticated).is_err());
    }
}
