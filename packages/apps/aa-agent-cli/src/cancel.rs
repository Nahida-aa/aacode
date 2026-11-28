//! Ctrl-C 与 agent 取消的桥接。
//!
//! 库层只认识 [`aa_agent::CancelToken`]；「信号从哪来、当前哪一轮可以取消」
//! 是应用的事。这里维护一个「当前 turn」的槽位：
//!
//! - 每轮开始 [`CancelHub::begin`] 放一个新 token；
//! - 轮结束 [`CancelHub::finish`] 清空槽位；
//! - 常驻的 Ctrl-C watcher 只取消槽位里的 token。
//!
//! 这样第一次 Ctrl-C 是协作式取消（会话能正常收尾），槽位为空时（交互模式
//! 停在提示符）或 token 已经取消时再按一次则直接退出。

use std::sync::{Arc, Mutex};

use aa_agent::CancelToken;
use aa_agent::cancel::CancelReason;

/// 进程级的「当前可取消 turn」。
#[derive(Clone, Default)]
pub struct CancelHub {
    current: Arc<Mutex<Option<CancelToken>>>,
}

impl CancelHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// 开始一轮：返回新 token，并把它设为 Ctrl-C 的目标。
    pub fn begin(&self) -> CancelToken {
        let token = CancelToken::new();
        *self.current.lock().unwrap() = Some(token.clone());
        token
    }

    /// 一轮结束：清空槽位。之后 Ctrl-C 视为「退出」。
    pub fn finish(&self) {
        *self.current.lock().unwrap() = None;
    }

    /// 安装常驻 Ctrl-C watcher。必须在 tokio runtime 内调用。
    pub fn install(&self) {
        let current = self.current.clone();
        tokio::spawn(async move {
            loop {
                if tokio::signal::ctrl_c().await.is_err() {
                    break;
                }
                let token = current.lock().unwrap().clone();
                match token {
                    Some(token) if !token.is_cancelled() => {
                        eprintln!("\n# 收到 Ctrl-C，正在取消…（再按一次强制退出）");
                        token.cancel(CancelReason::User);
                    }
                    // 没有正在跑的 turn（交互模式提示符），或已经取消过：硬退出。
                    _ => std::process::exit(130),
                }
            }
        });
    }
}
