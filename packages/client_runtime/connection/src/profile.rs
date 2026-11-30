//! 连接配置：一次「怎么连某台 server」的持久化描述（t3code `ConnectionProfile` 对位）。
//!
//! 三份数据分开落盘：
//! - [`crate::ConnectionCatalog`]：展示字段，按 `server_id` 分键；
//! - [`crate::Credentials`]：凭据，按 `server_id` 分键；
//! - 这里：接入方式本身——直连地址 / SSH 主机 / relay 对端。
//!
//! 今天只有直连在用（地址同时记在目录里），而且传输层还没消费本模块；relay / SSH
//! 落地后，目录与凭据都改成按 [`ConnectionId`] 索引，`server_id` 变成配置里的一个字段。
//!
//! TODO(relay)：`Relay` 需要补中转端点与 DPoP 授权的绑定信息（t3code `authorizeDpop`）。
//! TODO(ssh)：`Ssh` 需要补端口、密钥路径 / ssh-agent、known_hosts 策略。
//! TODO(catalog)：目录条目加 `connection_id`，同一 server 的多种到达方式各记一条。
//! TODO(pairing)：首次配对时生成 [`ConnectionId`] 并写入本库；目前配对只写目录 + 凭据。

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock, RwLockWriteGuard};

use aacode_storage::Storage;
use aacode_transport::ConnectionTarget;
use serde::{Deserialize, Serialize};

/// 连接配置在存储里的 key。
pub const PROFILES_KEY: &str = "connection_profiles";

/// 接入配置的 id。
///
/// **不是** `server_id`：同一台 server 可以有多份配置（直连 / SSH / relay），
/// 各自带自己的凭据与参数；`server_id` 是探测后校验的对端身份。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ConnectionId(String);

impl ConnectionId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ConnectionId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// 一条配置：展示用的 label + 到达方式。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionProfile {
    pub id: ConnectionId,
    pub label: String,
    pub kind: ProfileKind,
}

/// 到达方式与各自的参数。
///
/// `Primary`（主环境）**不入本库**：它的地址与凭据都由宿主 / 页面给出，客户端不存档；
/// 只有需要「下次还能自己连上」的到达方式才需要 profile。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProfileKind {
    /// 直连：地址 + 该 server 的身份（校验 descriptor 时用）。
    Direct {
        host: String,
        server_id: Option<String>,
    },
    /// SSH 隧道：主机在这里，凭据库另存隧道用的密钥 / profile 引用。
    Ssh {
        host: String,
        user: Option<String>,
    },
    /// 云端中转：没有地址，端点与授权由中转侧按 environment 换。
    Relay { environment_id: String },
}

/// 一条已登记的路由：目录条目最终要存的东西（对位 t3code `ConnectionRegistration`）。
///
/// 区别在「需要什么才能连」，这决定了它能不能被误解成「本机」：
/// - [`ConnectionRegistration::Primary`]：只要 target，地址与凭据由宿主提供——
///   主环境，网页端可以是远端地址，不承诺 loopback；
/// - [`ConnectionRegistration::Bearer`] / [`ConnectionRegistration::Ssh`]：
///   target + profile（凭据另存，按 [`ConnectionId`] 取）；
/// - [`ConnectionRegistration::Relay`]：只要 target，端点与授权由中转侧换。
///
/// TODO(catalog)：`ConnectionEntry` 改为存这个联合体并按其分条（同一 server 多条路由）；
/// 届时需要给 `ConnectionTarget` 加 serde。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionRegistration {
    Primary {
        target: ConnectionTarget,
    },
    Bearer {
        target: ConnectionTarget,
        profile: ConnectionId,
    },
    Ssh {
        target: ConnectionTarget,
        profile: ConnectionId,
    },
    Relay {
        target: ConnectionTarget,
    },
}

/// 本地连接配置库（多 server、多到达方式）。
///
/// 句柄可 Clone；存取都只碰自己那份 key。今天的写入方是配对流程（TODO(pairing)），
/// 读取方将是 relay / SSH 的解析步骤（t3code 的 broker）。
#[derive(Debug, Clone)]
pub struct ConnectionProfiles<S: Storage> {
    store: S,
    profiles: Arc<RwLock<BTreeMap<ConnectionId, ConnectionProfile>>>,
}

impl<S: Storage> ConnectionProfiles<S> {
    /// 从存储读配置；记录损坏时返回错误，调用方用 [`Self::empty`] 兜底
    /// （代价只是重新配对一次）。
    pub async fn load(store: S) -> Result<Self, String> {
        let profiles = match store.load(PROFILES_KEY).await? {
            Some(text) => serde_json::from_str(&text)
                .map_err(|error| format!("解析连接配置失败: {error}"))?,
            None => BTreeMap::new(),
        };
        Ok(Self {
            store,
            profiles: Arc::new(RwLock::new(profiles)),
        })
    }

    pub fn empty(store: S) -> Self {
        Self {
            store,
            profiles: Arc::new(RwLock::new(BTreeMap::new())),
        }
    }

    /// 全部配置（设置页 / 连接切换用）。
    pub fn all(&self) -> Vec<ConnectionProfile> {
        self.write_guard().values().cloned().collect()
    }

    pub fn get(&self, id: &ConnectionId) -> Option<ConnectionProfile> {
        self.write_guard().get(id).cloned()
    }

    /// 新增或覆盖一条配置。
    pub async fn upsert(&self, profile: ConnectionProfile) -> Result<(), String> {
        let snapshot = {
            let mut profiles = self.write_guard();
            profiles.insert(profile.id.clone(), profile);
            profiles.clone()
        };
        self.persist(&snapshot).await
    }

    /// 移除一条配置（设置页的「忘记这台设备」）。
    pub async fn remove(&self, id: &ConnectionId) -> Result<(), String> {
        let snapshot = {
            let mut profiles = self.write_guard();
            profiles.remove(id);
            profiles.clone()
        };
        self.persist(&snapshot).await
    }

    async fn persist(
        &self,
        profiles: &BTreeMap<ConnectionId, ConnectionProfile>,
    ) -> Result<(), String> {
        let text = serde_json::to_string_pretty(profiles)
            .map_err(|error| format!("序列化连接配置失败: {error}"))?;
        self.store.save(PROFILES_KEY, &text).await
    }

    fn write_guard(&self) -> RwLockWriteGuard<'_, BTreeMap<ConnectionId, ConnectionProfile>> {
        self.profiles
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::MemoryStorage;

    fn direct(id: &str, host: &str) -> ConnectionProfile {
        ConnectionProfile {
            id: ConnectionId::new(id),
            label: "desk".to_owned(),
            kind: ProfileKind::Direct {
                host: host.to_owned(),
                server_id: None,
            },
        }
    }

    #[tokio::test]
    async fn stores_and_reloads_profiles() {
        let store = MemoryStorage::default();
        let profiles = ConnectionProfiles::load(store.clone()).await.unwrap();
        assert!(profiles.all().is_empty());

        profiles.upsert(direct("c1", "127.0.0.1:19999")).await.unwrap();

        let reloaded = ConnectionProfiles::load(store).await.unwrap();
        assert_eq!(
            reloaded.get(&ConnectionId::new("c1")),
            Some(direct("c1", "127.0.0.1:19999"))
        );
    }

    /// 同一台 server 的两种到达方式是两条配置：key 是 ConnectionId，不是 server_id。
    #[tokio::test]
    async fn same_server_can_have_two_routes() {
        let store = MemoryStorage::default();
        let profiles = ConnectionProfiles::load(store).await.unwrap();
        profiles.upsert(direct("direct", "192.168.1.9:19999")).await.unwrap();
        profiles
            .upsert(ConnectionProfile {
                id: ConnectionId::new("relay"),
                label: "desk (relay)".to_owned(),
                kind: ProfileKind::Relay {
                    environment_id: "env-1".to_owned(),
                },
            })
            .await
            .unwrap();

        assert_eq!(profiles.all().len(), 2);
    }

    #[tokio::test]
    async fn corrupted_file_falls_back_to_empty() {
        let store = MemoryStorage::default();
        store.save(PROFILES_KEY, "not json").await.unwrap();
        assert!(ConnectionProfiles::load(store.clone()).await.is_err());
        assert!(ConnectionProfiles::empty(store).all().is_empty());
    }
}
