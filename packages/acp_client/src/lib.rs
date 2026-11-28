//! ACP 客户端核心：连外部 agent，把 `session/update` 投影成 thread entries。
//!
//! 不依赖 iced、不依赖 LLM provider。aacode-cli 与桌面端共用这一层。

pub mod entries;
pub mod permission;
pub mod spawn;
pub mod session_v1;
pub mod session_loop;
pub mod session;

pub use entries::{ThreadEntry, ThreadProjection, ThreadState, ToolStatus};
pub use session_loop::{Input as SessionInput, run_session_auto, run_session_v1, run_session_v2};
pub use permission::{PermissionChannels, PermissionClient, PermissionDecision, PermissionOptionInfo, PermissionPrompt, permission_channels};
pub use spawn::{AcpAgentSpec, SpawnedAgent};
pub use session::{PromptOutcome, SessionError, run_prompt, run_prompt_auto, spawn_prompt_command};
