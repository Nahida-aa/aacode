//! aacode server library: shared state + RPC handlers.
//!
//! The binary (`main.rs`) is a thin wrapper that parses args and calls `bootstrap::run`.
//!
//! fnrpc migration: one crate = one Ctx = one router. See .agents/fnrpc-migration-plan.md.

fnrpc::define_ctx!(crate::state::ServerState);
fnrpc::set_codec!(fnrpc::codec::JsonCodecPlugin);

/// fnrpc procedures. Same-name functions: server build = handler,
/// client build = stub (no Ctx in signature).
pub mod procedures;

pub mod agents;
pub mod auth;
pub mod bootstrap;
pub mod capability_cache;
pub mod domains;
pub mod environment;
pub mod handoff;
pub mod http;
pub mod lock;
pub mod project_registry;
pub mod settings;
pub mod thread_store;
pub mod state;
pub mod ws;
