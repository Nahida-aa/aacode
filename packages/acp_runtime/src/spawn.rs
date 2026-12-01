//! 外部 ACP agent 的启动配置，对应 t3code 的 `AcpSpawnInput`。
//!
//! 字段刻意与 t3code 对齐：command / args / cwd / env / extend_env / process_group。
//! SDK 自带的 `AcpAgentConfig` 不支持子进程 cwd，所以这里自己 spawn，
//! 用 `ByteStreams` 接 ACP 的 JSON-RPC 行协议。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};

use agent_client_protocol::{ByteStreams, Error};

use acp_types::AgentDescriptor;

/// 启动一个外部 agent 所需的全部参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpAgentSpec {
    pub command: String,
    pub args: Vec<String>,
    /// 子进程工作目录（`None` = 继承当前进程）。
    /// 与 ACP `session/new` 的 cwd 是两个不同的东西。
    pub cwd: Option<PathBuf>,
    /// 显式环境变量。
    pub env: BTreeMap<String, String>,
    /// 是否继承当前进程的环境变量；默认 `true`。
    /// `false` 时子进程只拿到 `env` 里的变量（t3code 的语义）。
    pub extend_env: bool,
    /// 是否让子进程成为独立进程组 leader，退出时杀整组。
    /// 默认 `true`——`npx` / `uvx` 这类 wrapper 会留下真正的 agent 进程，
    /// 只杀直接子进程会 orphan 掉它。
    pub process_group: bool,
}

impl AcpAgentSpec {
    /// 从命令行字符串构造（简单空格分词），全部取默认值。
    pub fn from_command(command: &str) -> Self {
        let mut parts = command.split_whitespace();
        let command = parts.next().unwrap_or_default().to_owned();
        Self {
            command,
            args: parts.map(str::to_owned).collect(),
            cwd: None,
            env: BTreeMap::new(),
            extend_env: true,
            process_group: true,
        }
    }

    pub fn new(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::new(),
            extend_env: true,
            process_group: true,
        }
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn cwd(mut self, cwd: impl AsRef<Path>) -> Self {
        self.cwd = Some(cwd.as_ref().to_path_buf());
        self
    }

    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(name.into(), value.into());
        self
    }

    /// 不继承当前环境变量；子进程只拿到显式 `env`。
    pub fn env_clear(mut self) -> Self {
        self.extend_env = false;
        self
    }

    /// 关闭独立进程组（不推荐；wrapper 启动的 agent 可能残留）。
    pub fn no_process_group(mut self) -> Self {
        self.process_group = false;
        self
    }

    /// 从 server 解析出的 [`AgentDescriptor`] 构造启动参数。
    pub fn from_descriptor(descriptor: &AgentDescriptor) -> Self {
        let mut spec = Self::from_command(&descriptor.command);
        spec.args.clone_from(&descriptor.args);
        spec.env.clone_from(&descriptor.env);
        spec
    }
}

/// spawn 出来的 agent：拿到它的字节流 transport，进程句柄由 guard 持有。
pub struct SpawnedAgent {
    /// 接到 ACP JSON-RPC 行协议上的 transport。
    pub transport: ByteStreams<
        blocking::Unblock<std::process::ChildStdin>,
        blocking::Unblock<std::process::ChildStdout>,
    >,
    /// 持有子进程；Drop 时杀进程组。字段本身不被读，但它的 Drop 是清理语义。
    #[allow(dead_code)]
    guard: ChildGuard,
}

impl SpawnedAgent {
    pub fn spawn(spec: &AcpAgentSpec) -> Result<Self, Error> {
        let mut command = std::process::Command::new(&spec.command);
        command.args(&spec.args);
        if let Some(cwd) = &spec.cwd {
            command.current_dir(cwd);
        }
        if spec.extend_env {
            for (name, value) in &spec.env {
                command.env(name, value);
            }
        } else {
            command.env_clear();
            for (name, value) in &spec.env {
                command.env(name, value);
            }
        }
        #[cfg(unix)]
        if spec.process_group {
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = command.spawn().map_err(Error::into_internal_error)?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::internal_error().data("agent stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::internal_error().data("agent stdout unavailable"))?;

        Ok(Self {
            transport: ByteStreams::new(
                blocking::Unblock::new(stdin),
                blocking::Unblock::new(stdout),
            ),
            guard: ChildGuard(child),
        })
    }
}

/// Drop 时杀掉子进程；Unix 上按进程组杀，覆盖 wrapper 留下的真实 agent。
struct ChildGuard(Child);

impl<R> agent_client_protocol::ConnectTo<R> for SpawnedAgent
where
    R: agent_client_protocol::Role,
{
    /// 把「字节流 + 进程守卫」当成一个 transport：连接活多久，子进程活多久。
    async fn connect_to(
        self,
        counterpart: impl agent_client_protocol::ConnectTo<R::Counterpart>,
    ) -> Result<(), Error> {
        let Self { transport, guard } = self;
        let result = <_ as agent_client_protocol::ConnectTo<R>>::connect_to(transport, counterpart).await;
        drop(guard);
        result
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            // 进程组 leader 的 pgid == pid；负号表示发给整个组。
            unsafe {
                libc::kill(-(self.0.id() as libc::pid_t), libc::SIGKILL);
            }
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_command_splits_and_defaults() {
        let spec = AcpAgentSpec::from_command("rig acp --stdio");
        assert_eq!(spec.command, "rig");
        assert_eq!(spec.args, ["acp", "--stdio"]);
        assert_eq!(spec.cwd, None);
        assert!(spec.extend_env);
        assert!(spec.process_group);
    }

    #[test]
    fn env_clear_disables_inheritance() {
        let spec = AcpAgentSpec::new("agent").env("RUST_LOG", "debug").env_clear();
        assert!(!spec.extend_env);
        assert_eq!(spec.env.get("RUST_LOG").map(String::as_str), Some("debug"));
    }
}
