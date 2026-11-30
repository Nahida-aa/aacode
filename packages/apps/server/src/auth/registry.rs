//! 客户端登记表：每个配对过的客户端一份凭据，可列出、可单独撤销（R4）。
//!
//! 文件 `{home}/clients.json`（0600），存的是凭据的 SHA-256 摘要而不是明文：
//! 读到文件（或误导出）也拿不到能用于认证的东西（R3/R8）。明文凭据只在
//! 认证成功的那一次响应里出现。撤销只置 `revoked_at`、保留记录，用来回答
//! 「谁曾经连过」。

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use aacode_contracts::{AuthSource, ClientInfo, ClientKind, ClientSummary};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 一条登记记录（落盘格式）。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ClientRecord {
    client_id: String,
    token_hash: String,
    label: String,
    kind: ClientKind,
    version: String,
    source: AuthSource,
    peer: String,
    created_at: String,
    last_seen_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revoked_at: Option<String>,
}

impl ClientRecord {
    fn summary(&self) -> ClientSummary {
        ClientSummary {
            client_id: self.client_id.clone(),
            label: self.label.clone(),
            kind: self.kind,
            version: self.version.clone(),
            source: self.source,
            peer: self.peer.clone(),
            created_at: self.created_at.clone(),
            last_seen_at: self.last_seen_at.clone(),
            revoked_at: self.revoked_at.clone(),
        }
    }
}

/// 客户端登记表。句柄可共享（内部一把锁），读写都落同一份文件。
pub struct ClientRegistry {
    path: PathBuf,
    clients: Mutex<Vec<ClientRecord>>,
}

impl ClientRegistry {
    /// 读登记表。文件损坏时按空表启动并返回告警，不影响 server 启动（R10 同一原则）；
    /// 代价是已撤销/已登记的远端需要重新配对。
    pub fn load(path: PathBuf) -> (Self, Option<String>) {
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Vec<ClientRecord>>(&text) {
                Ok(clients) => (
                    Self {
                        path,
                        clients: Mutex::new(clients),
                    },
                    None,
                ),
                Err(error) => (
                    Self::empty(path),
                    Some(format!("客户端登记表损坏（{error}），按空表启动")),
                ),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Self::empty(path), None),
            Err(error) => (
                Self::empty(path),
                Some(format!("读取客户端登记表失败（{error}），按空表启动")),
            ),
        }
    }

    fn empty(path: PathBuf) -> Self {
        Self {
            path,
            clients: Mutex::new(Vec::new()),
        }
    }

    /// 登记一个客户端，返回 `(client_id, 明文凭据)`。
    ///
    /// `credential` 为 `Some` 表示用一份**已知**凭据登记（同机引导凭据）：同一份凭据
    /// 只有一条有效记录，否则每次桌面端启动都会多一条「谁连过」。`None` 则给新客户端
    /// 发一份新凭据——明文只在这里出现一次，之后只能靠摘要比对。
    ///
    /// 已撤销的记录不会被复用：拿同一份凭据再来会得到一条新记录（撤销只影响当时那一条）。
    pub fn register(
        &self,
        credential: Option<String>,
        client: &ClientInfo,
        source: AuthSource,
        peer: &str,
    ) -> (String, String) {
        let credential = credential.unwrap_or_else(generate_credential);
        let token_hash = hash_credential(&credential);
        let now = now_utc();
        let mut clients = self.lock();
        if let Some(existing) = clients.iter_mut().find(|record| {
            record.revoked_at.is_none()
                && super::constant_time_eq(record.token_hash.as_bytes(), token_hash.as_bytes())
        }) {
            existing.label = client.label.clone();
            existing.kind = client.kind;
            existing.version = client.version.clone();
            existing.source = source;
            existing.peer = peer.to_owned();
            existing.last_seen_at = now;
            let client_id = existing.client_id.clone();
            self.persist(&clients);
            return (client_id, credential);
        }
        let client_id = format!("c{:032x}", rand::random::<u128>());
        clients.push(ClientRecord {
            client_id: client_id.clone(),
            token_hash,
            label: client.label.clone(),
            kind: client.kind,
            version: client.version.clone(),
            source,
            peer: peer.to_owned(),
            created_at: now.clone(),
            last_seen_at: now,
            revoked_at: None,
        });
        self.persist(&clients);
        (client_id, credential)
    }

    /// 凭据属于某个未撤销的客户端时返回它的 `client_id`，并更新最近连接时间。
    pub fn verify_and_touch(&self, credential: &str) -> Option<String> {
        let hash = hash_credential(credential);
        let mut clients = self.lock();
        let record = clients.iter_mut().find(|record| {
            record.revoked_at.is_none()
                && super::constant_time_eq(record.token_hash.as_bytes(), hash.as_bytes())
        })?;
        record.last_seen_at = now_utc();
        let client_id = record.client_id.clone();
        self.persist(&clients);
        Some(client_id)
    }

    /// 撤销某个客户端。重复撤销是幂等的；未知 id 返回错误。
    pub fn revoke(&self, client_id: &str) -> Result<(), String> {
        let mut clients = self.lock();
        let record = clients
            .iter_mut()
            .find(|record| record.client_id == client_id)
            .ok_or_else(|| format!("未知客户端: {client_id}"))?;
        if record.revoked_at.is_none() {
            record.revoked_at = Some(now_utc());
            self.persist(&clients);
        }
        Ok(())
    }

    /// 全部记录（按配对先后；含已撤销的）。
    pub fn list(&self) -> Vec<ClientSummary> {
        self.lock().iter().map(ClientRecord::summary).collect()
    }

    /// 该客户端是否已不能继续使用（撤销过，或记录已不存在）。
    pub fn is_revoked(&self, client_id: &str) -> bool {
        !self
            .lock()
            .iter()
            .any(|record| record.client_id == client_id && record.revoked_at.is_none())
    }

    fn lock(&self) -> MutexGuard<'_, Vec<ClientRecord>> {
        self.clients.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 落盘失败不阻断认证：本次会话仍然有效，但重启后要重新配对。
    fn persist(&self, clients: &[ClientRecord]) {
        let text = match serde_json::to_string_pretty(clients) {
            Ok(text) => text,
            Err(error) => {
                eprintln!("warning: 客户端登记表序列化失败: {error}");
                return;
            }
        };
        if let Err(error) = crate::environment::write_private(&self.path, &text) {
            eprintln!("warning: 客户端登记表写入失败: {error}");
        }
    }
}

/// 64 位十六进制凭据（128 位随机 ×2），与旧版全局令牌同形状但作用域是单客户端。
fn generate_credential() -> String {
    format!(
        "{:032x}{:032x}",
        rand::random::<u128>(),
        rand::random::<u128>()
    )
}

fn hash_credential(credential: &str) -> String {
    format!("{:x}", Sha256::digest(credential.as_bytes()))
}

/// Unix 秒 → `YYYY-MM-DD HH:MM:SSZ`（UTC）。
///
/// 自己算而不引时间库：只用于展示「什么时候配对的」，不参与任何判定。
fn now_utc() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    format_utc(seconds)
}

fn format_utc(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// 天数（1970-01-01 起）→ 公历年月日（Howard Hinnant 的 civil_from_days）。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 { shifted } else { shifted - 146_096 } / 146_097;
    let day_of_era = (shifted - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::{ClientRegistry, format_utc};
    use aacode_contracts::{AuthSource, ClientInfo, ClientKind};

    fn registry() -> ClientRegistry {
        let dir = std::env::temp_dir().join(format!("aacode-registry-{:x}", rand::random::<u64>()));
        ClientRegistry::load(dir.join("clients.json")).0
    }

    fn client(label: &str) -> ClientInfo {
        ClientInfo {
            label: label.to_owned(),
            kind: ClientKind::Cli,
            version: "2027.1.1".to_owned(),
            protocol_version: aacode_contracts::PROTOCOL_VERSION,
        }
    }

    #[test]
    fn registers_and_verifies_credential() {
        let registry = registry();
        let (client_id, credential) = registry.register(
            None,
            &client("laptop"),
            AuthSource::PairingCode,
            "1.2.3.4:5",
        );
        assert_eq!(credential.len(), 64);
        assert_eq!(registry.verify_and_touch(&credential).as_deref(), Some(client_id.as_str()));
        assert_eq!(registry.verify_and_touch("wrong"), None);
        // 列表不含凭据或摘要。
        let listed = registry.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].source, AuthSource::PairingCode);
        let text = serde_json::to_string(&listed).unwrap();
        assert!(!text.contains(&credential));
    }

    /// 已知凭据（同机引导）重复登记只复用一条记录：每次桌面端启动不该多一条。
    #[test]
    fn known_credential_reuses_its_record() {
        let registry = registry();
        let first = registry.register(
            Some("local-token".to_owned()),
            &client("laptop"),
            AuthSource::Bootstrap,
            "127.0.0.1:1",
        );
        let second = registry.register(
            Some("local-token".to_owned()),
            &client("laptop-renamed"),
            AuthSource::Bootstrap,
            "127.0.0.1:2",
        );
        assert_eq!(first.0, second.0);
        assert_eq!(first.1, "local-token");
        let listed = registry.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].label, "laptop-renamed", "展示字段跟随最近一次连接");
        assert_eq!(listed[0].peer, "127.0.0.1:2");
    }

    /// R4：撤销 A 不影响 B；A 的凭据立即失效。
    #[test]
    fn revoke_affects_only_that_client() {
        let registry = registry();
        let (a, credential_a) =
            registry.register(None, &client("a"), AuthSource::PairingCode, "");
        let (b, credential_b) =
            registry.register(None, &client("b"), AuthSource::PairingCode, "");
        registry.revoke(&a).unwrap();

        assert_eq!(registry.verify_and_touch(&credential_a), None);
        assert_eq!(registry.verify_and_touch(&credential_b).as_deref(), Some(b.as_str()));

        let listed = registry.list();
        assert!(listed.iter().any(|item| item.client_id == a && item.revoked_at.is_some()));
        assert!(listed.iter().any(|item| item.client_id == b && item.revoked_at.is_none()));
        assert_eq!(registry.revoke(&a), Ok(()), "重复撤销应幂等");
        assert!(registry.revoke("c-unknown").is_err());
    }

    #[test]
    fn corrupted_file_falls_back_to_empty_registry() {
        let dir = std::env::temp_dir().join(format!("aacode-registry-{:x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("clients.json");
        std::fs::write(&path, "not json").unwrap();
        let (registry, warning) = ClientRegistry::load(path);
        assert!(warning.is_some());
        assert!(registry.list().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn formats_utc_timestamps() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00Z");
        // 2026-11-30 06:12:44Z
        assert_eq!(format_utc(1_796_019_164), "2026-11-30 06:12:44Z");
    }
}
