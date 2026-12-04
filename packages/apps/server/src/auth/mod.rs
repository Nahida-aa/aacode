//! server 端认证：策略分档 + 一次性配对码 + 每客户端凭据（ADR 0006）。
//!
//! 三条入口按顺序判定（与需求 R1–R6 对应）：
//! 1. 引导文件里的本机凭据：同机桌面端零输入（R1），最优先；
//! 2. 已登记的客户端凭据：重启后免重新配对（R5），命中即刷新最近连接时间；
//! 3. 一次性配对码：远端首次连接（R2/R3），用掉即换新。
//!
//! 三条都不匹配时才拒绝，且拒绝原因分类可区分、不含凭据（R6）。
//! 未认证的连接在 `main` 的分发里被挡住，拿不到任何会话/项目数据（R2）。

pub mod pairing;
pub mod policy;
pub mod registry;

pub use policy::ServerAuthPolicy;

use std::net::SocketAddr;

use aacode_contracts::{
    AuthFailure, AuthSource, ClientInfo, ClientSummary, PROTOCOL_VERSION, protocol_compatible,
};
use tokio::sync::broadcast;

use pairing::PairingGate;
use registry::ClientRegistry;

/// 一次成功认证的结果。
pub struct Session {
    /// 本次连接的身份。广播里带 origin，客户端据此判断「是不是自己发起的」。
    pub client_id: String,
    /// 该客户端之后可用的长期凭据（明文只在这里出现一次）。
    pub client_token: String,
}

/// 认证尝试。
pub struct AuthAttempt {
    pub outcome: Result<Session, AuthFailure>,
    /// 配对码已作废（用掉 / 过期 / 试完）时换上的新码：调用方打印到终端。
    /// 成功也会带新码——用掉的码不能留着继续用。
    pub renewed_code: Option<String>,
}

/// server 端认证状态：策略、本机凭据、配对码、客户端登记表。
pub struct Auth {
    policy: ServerAuthPolicy,
    /// 引导文件里的本机凭据：同机桌面端零输入（R1）。不再作为全局令牌下发给客户端。
    local_token: String,
    pairing: PairingGate,
    registry: ClientRegistry,
    /// 撤销通知：连接收到自己的 `client_id` 后主动断开（R4）。
    revocations: broadcast::Sender<String>,
}

impl Auth {
    pub fn new(policy: ServerAuthPolicy, local_token: String, registry: ClientRegistry) -> Self {
        let (revocations, _) = broadcast::channel(64);
        Self {
            policy,
            local_token,
            pairing: PairingGate::new(),
            registry,
            revocations,
        }
    }

    /// 启动时打印到终端的当前配对码。
    pub fn pairing_code(&self) -> String {
        self.pairing.current()
    }

    /// 认证。`peer` 是连接的真实对端地址（loopback 判定要用它，不能用客户端自报值）。
    pub fn authenticate(
        &self,
        credential: &str,
        client: &ClientInfo,
        peer: SocketAddr,
    ) -> AuthAttempt {
        // 先判协议版本：版本不兼容时凭据对错都没有意义，也不该消耗配对尝试次数。
        if !protocol_compatible(client.protocol_version) {
            return AuthAttempt {
                outcome: Err(AuthFailure::UnsupportedProtocol {
                    server_protocol: PROTOCOL_VERSION,
                }),
                renewed_code: None,
            };
        }
        let peer_text = peer.to_string();
        // 显式关闭认证：协议版本仍要匹配（否则客户端拿到的是它解析不了的帧），
        // 但凭据一律不看，直接按「无认证客户端」登记。
        //
        // 用空凭据登记：所有无认证客户端复用同一条记录（登记表不会随连接数增长），
        // 且空凭据在启用认证的 server 上永远不会被当成有效凭据。
        if !self.policy.requires_auth() {
            return AuthAttempt {
                outcome: Ok(self.register(
                    client,
                    AuthSource::NoAuth,
                    &peer_text,
                    Some(String::new()),
                )),
                renewed_code: None,
            };
        }
        let credential = credential.trim();
        if !credential.is_empty() {
            if constant_time_eq(credential.as_bytes(), self.local_token.as_bytes()) {
                // 本机凭据是「同一台机器」的身份，重复认证复用同一条记录。
                return AuthAttempt {
                    outcome: Ok(self.register(
                        client,
                        AuthSource::Bootstrap,
                        &peer_text,
                        Some(self.local_token.clone()),
                    )),
                    renewed_code: None,
                };
            }
            if let Some(client_id) = self.registry.verify_and_touch(credential) {
                // 沿用已有凭据：不再下发新凭据，重启后照旧可用（R5）。
                return AuthAttempt {
                    outcome: Ok(Session {
                        client_id,
                        client_token: credential.to_owned(),
                    }),
                    renewed_code: None,
                };
            }
        }
        // 只有码形状的输入才当配对码试：64 位旧凭据走不到这里当配对码，
        // 既不会误报「配对码错误」，也不会消耗尝试次数。
        if pairing::looks_like_code(credential) {
            let attempt = self.pairing.verify(credential);
            if attempt.paired {
                return AuthAttempt {
                    outcome: Ok(self.register(
                        client,
                        AuthSource::PairingCode,
                        &peer_text,
                        None,
                    )),
                    renewed_code: attempt.renewed,
                };
            }
            if attempt.renewed.is_none() {
                // 只是输错：剩余次数只写进 server 终端日志，不回给客户端（R6）。
                eprintln!("配对码错误（剩余 {} 次尝试）", attempt.attempts_left);
            }
            return AuthAttempt {
                outcome: Err(AuthFailure::InvalidPairingCode),
                renewed_code: attempt.renewed,
            };
        }
        // 本机监听时 loopback 对端地址即信任（同 OS 用户之间的进程，R1 的 CLI/浏览器路径）。
        // `0.0.0.0` 绑定时策略是 RemoteReachable，这里不会命中。
        if self.policy.trusts_loopback() && peer.ip().is_loopback() {
            return AuthAttempt {
                outcome: Ok(self.register(client, AuthSource::Loopback, &peer_text, None)),
                renewed_code: None,
            };
        }
        AuthAttempt {
            outcome: Err(if credential.is_empty() {
                AuthFailure::CredentialRequired
            } else {
                // 未知的非码形状凭据：曾经有效但已被撤销，或根本不是本 server 发的。
                AuthFailure::RevokedCredential
            }),
            renewed_code: None,
        }
    }

    fn register(
        &self,
        client: &ClientInfo,
        source: AuthSource,
        peer: &str,
        credential: Option<String>,
    ) -> Session {
        let (client_id, client_token) = self.registry.register(credential, client, source, peer);
        Session {
            client_id,
            client_token,
        }
    }

    /// 全部登记过的客户端（含已撤销的）。
    pub fn clients(&self) -> Vec<ClientSummary> {
        self.registry.list()
    }

    /// 撤销某个客户端：登记表置撤销时间，并通知所有连接断开它（R4）。
    /// 其它客户端不受影响。
    ///
    /// 本机引导凭据是文件级信任：撤销它只清掉当前这条记录，同机客户端下次
    /// 仍可用 `local_server.json` 重新登记（R1 优先于「锁死本机」）。
    pub fn revoke(&self, client_id: &str) -> Result<Vec<ClientSummary>, String> {
        self.registry.revoke(client_id)?;
        let _ = self.revocations.send(client_id.to_owned());
        Ok(self.registry.list())
    }

    /// 订阅撤销通知：连接收到自己的 id 时主动断开。
    pub fn revocations(&self) -> broadcast::Receiver<String> {
        self.revocations.subscribe()
    }

    /// 撤销事件丢失时的兜底查询：登记表里已撤销（或已不存在）就不该继续连着。
    pub fn is_revoked(&self, client_id: &str) -> bool {
        self.registry.is_revoked(client_id)
    }
}

/// 定长比较：凭据比对不因提前返回而泄漏前缀长度。
pub(crate) fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

#[cfg(test)]
mod tests {
    use super::{Auth, AuthAttempt, ServerAuthPolicy, Session};
    use aacode_contracts::{
        AuthFailure, AuthSource, ClientInfo, ClientKind, PROTOCOL_VERSION, SUPPORTED_PROTOCOL_MIN,
    };
    use std::net::SocketAddr;

    const LOCAL_TOKEN: &str = "local-bootstrap-token";

    fn auth(policy: ServerAuthPolicy) -> Auth {
        let dir = std::env::temp_dir().join(format!("aacode-auth-{:x}", rand::random::<u64>()));
        let (registry, warning) = super::registry::ClientRegistry::load(dir.join("clients.json"));
        assert!(warning.is_none());
        Auth::new(policy, LOCAL_TOKEN.to_owned(), registry)
    }

    fn client() -> ClientInfo {
        ClientInfo {
            label: "laptop".to_owned(),
            kind: ClientKind::Cli,
            version: "2027.1.1".to_owned(),
            protocol_version: PROTOCOL_VERSION,
        }
    }

    fn loopback() -> SocketAddr {
        "127.0.0.1:43210".parse().unwrap()
    }

    fn remote() -> SocketAddr {
        "192.168.1.20:43210".parse().unwrap()
    }

    fn paired(attempt: AuthAttempt) -> Session {
        match attempt.outcome {
            Ok(session) => session,
            Err(reason) => panic!("期望认证成功，实际失败: {reason}"),
        }
    }

    fn failure(attempt: AuthAttempt) -> AuthFailure {
        match attempt.outcome {
            Ok(_) => panic!("期望认证失败"),
            Err(reason) => reason,
        }
    }

    /// R1：同机零输入——引导文件里的本机凭据直接通过，不需要配对码；
    /// 重复连接复用同一条记录（每次桌面端启动不该多一条「谁连过」）。
    #[test]
    fn bootstrap_token_authenticates_without_pairing() {
        let auth = auth(ServerAuthPolicy::DesktopManagedLocal);
        let session = paired(auth.authenticate(LOCAL_TOKEN, &client(), loopback()));
        assert!(!session.client_token.is_empty());
        let again = paired(auth.authenticate(LOCAL_TOKEN, &client(), loopback()));
        assert_eq!(again.client_id, session.client_id);
        assert_eq!(auth.clients().len(), 1);
        assert_eq!(auth.clients()[0].source, AuthSource::Bootstrap);
    }

    /// R2：对外可达时，没有凭据的连接只得到可区分的拒绝。
    #[test]
    fn remote_needs_credential() {
        let auth = auth(ServerAuthPolicy::RemoteReachable);
        assert_eq!(
            failure(auth.authenticate("", &client(), loopback())),
            AuthFailure::CredentialRequired
        );
        assert_eq!(
            failure(auth.authenticate("", &client(), remote())),
            AuthFailure::CredentialRequired
        );
        assert!(auth.clients().is_empty(), "拒绝不应留下登记记录");
    }

    /// loopback 地址即信任只在本机监听时成立。
    #[test]
    fn loopback_trust_follows_policy() {
        let loopback_policy = auth(ServerAuthPolicy::LoopbackBrowser);
        let session = paired(loopback_policy.authenticate("", &client(), loopback()));
        assert!(!session.client_id.is_empty());
        assert_eq!(loopback_policy.clients()[0].source, AuthSource::Loopback);

        let desktop_managed = auth(ServerAuthPolicy::DesktopManagedLocal);
        assert_eq!(
            failure(desktop_managed.authenticate("", &client(), loopback())),
            AuthFailure::CredentialRequired
        );

        let reachable = auth(ServerAuthPolicy::RemoteReachable);
        assert_eq!(
            failure(reachable.authenticate("", &client(), loopback())),
            AuthFailure::CredentialRequired
        );
    }

    /// 显式无认证：不看凭据、不消耗配对码，直接登记成无认证客户端。
    #[test]
    fn unsafe_no_auth_accepts_everything() {
        let auth = auth(ServerAuthPolicy::UnsafeNoAuth);
        let session = paired(auth.authenticate("", &client(), remote()));
        assert!(!session.client_id.is_empty());
        let again = paired(auth.authenticate("whatever", &client(), loopback()));
        assert_eq!(again.client_id, session.client_id, "同一客户端复用一条记录");
        assert_eq!(auth.clients()[0].source, AuthSource::NoAuth);
    }

    /// R3：配对码只能用一次；第二次用同一个码被拒。
    #[test]
    fn pairing_code_is_single_use() {
        let auth = auth(ServerAuthPolicy::RemoteReachable);
        let code = auth.pairing_code();
        let attempt = auth.authenticate(&code, &client(), remote());
        let renewed = attempt.renewed_code.clone().expect("用掉后应换新码");
        assert_ne!(renewed, code);
        assert_eq!(auth.pairing_code(), renewed, "终端上应有一个可用的新码");
        let first = paired(attempt);
        assert!(!first.client_token.is_empty());

        assert_eq!(
            failure(auth.authenticate(&code, &client(), remote())),
            AuthFailure::InvalidPairingCode
        );
        // 新码可用。
        paired(auth.authenticate(&renewed, &client(), remote()));
    }

    /// R4 + R5：每客户端凭据可撤销；撤销 A 不影响 B，撤销后 A 不能重连。
    #[test]
    fn credential_is_per_client_and_revocable() {
        let auth = auth(ServerAuthPolicy::RemoteReachable);
        let code = auth.pairing_code();
        let a = paired(auth.authenticate(&code, &client(), remote()));
        let b = paired(auth.authenticate(&auth.pairing_code(), &client(), remote()));
        assert_ne!(a.client_token, b.client_token, "每客户端一份凭据");

        // R5：重启后（这里用「拿已有凭据再认证一次」等价）不需要新码。
        assert_eq!(
            paired(auth.authenticate(&a.client_token, &client(), remote())).client_id,
            a.client_id
        );

        let listed = auth.revoke(&a.client_id).unwrap();
        assert!(
            listed
                .iter()
                .any(|item| item.client_id == a.client_id && item.revoked_at.is_some())
        );
        assert!(auth.is_revoked(&a.client_id));

        // 撤销后 A 的连接被通知断开（main 里据此关闭 socket）。
        let mut revocations = auth.revocations();
        auth.revoke(&a.client_id).unwrap();
        assert_eq!(revocations.try_recv().unwrap(), a.client_id);

        assert_eq!(
            failure(auth.authenticate(&a.client_token, &client(), remote())),
            AuthFailure::RevokedCredential
        );
        // B 照常工作。
        assert_eq!(
            paired(auth.authenticate(&b.client_token, &client(), remote())).client_id,
            b.client_id
        );
    }

    /// R6：协议版本不兼容单独一类，且不消耗配对尝试。
    #[test]
    fn protocol_mismatch_is_its_own_failure() {
        let auth = auth(ServerAuthPolicy::RemoteReachable);
        let mut old = client();
        // v6 是加法（只加字段与一种事件），下限仍是 v5；这里用真正的下限-1。
        old.protocol_version = SUPPORTED_PROTOCOL_MIN - 1;
        assert_eq!(
            failure(auth.authenticate(&auth.pairing_code(), &old, remote())),
            AuthFailure::UnsupportedProtocol {
                server_protocol: PROTOCOL_VERSION
            }
        );
        // 配对码没有被消耗。
        let code = auth.pairing_code();
        paired(auth.authenticate(&code, &client(), remote()));
    }

    /// 不是码形状的未知凭据按「已撤销」处理，不消耗配对尝试次数。
    #[test]
    fn unknown_token_does_not_burn_pairing_attempts() {
        let auth = auth(ServerAuthPolicy::RemoteReachable);
        let unknown = "a".repeat(64);
        for _ in 0..50 {
            assert_eq!(
                failure(auth.authenticate(&unknown, &client(), remote())),
                AuthFailure::RevokedCredential
            );
        }
        let code = auth.pairing_code();
        paired(auth.authenticate(&code, &client(), remote()));
    }

    /// 列表里不含任何可用于认证的信息（R3）。
    #[test]
    fn listed_clients_carry_no_secrets() {
        let auth = auth(ServerAuthPolicy::RemoteReachable);
        let code = auth.pairing_code();
        let session = paired(auth.authenticate(&code, &client(), remote()));
        let text = serde_json::to_string(&auth.clients()).unwrap();
        assert!(!text.contains(&session.client_token));
        assert!(!text.contains(&code));
    }
}
