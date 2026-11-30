//! 连接目录：本地记住「连过哪些 server」。
//!
//! 目录不是 source of truth，只是客户端缓存；里面**只有展示字段**，
//! 凭据在 [`crate::Credentials`] 里，两者分开落盘、分开读写（需求 R8）。
//! 目录损坏时不阻断启动：调用方用 [`ConnectionCatalog::empty`] 兜底（需求 R10）。

use std::sync::{Arc, PoisonError, RwLock, RwLockWriteGuard};

use aacode_contracts::ServerDescriptor;
use aacode_storage::Storage;
use serde::{Deserialize, Serialize};

/// 连接目录在存储里的 key。
pub const CATALOG_KEY: &str = "connections";

/// 目录里的一条：server 身份 + 最近一次连上用的地址。
///
/// 不含凭据：导出 / 展示这份数据时不会顺带把令牌带出去。
/// TODO(relay/ssh)：改按 `connection_id` 分条（同一 server 多种到达方式各一条），
/// `server_id` 仍是校验用的身份；见 [`crate::ConnectionProfiles`]。
/// 老文件里多出来的字段（例如旧版的 access_token）在反序列化时直接丢弃，
/// 不做兼容层——本仓库还没有标准版。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionEntry {
    pub server_id: String,
    /// 最近一次连上用的地址（主环境是宿主给的地址，存档直连是 profile 里的地址）。
    pub host: String,
    /// 接入配置 id：Direct / Ssh 有，主环境为 `None`。
    #[serde(default)]
    pub connection_id: Option<String>,
    pub label: String,
    /// 设备类型（t3code EnvironmentMachineKind），设置页用来画环境图标。
    #[serde(default)]
    pub machine: Option<String>,
    /// 上次连上时 server 的版本号。
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub last_connected_at: Option<String>,
}

/// 客户端本地的连接目录（多 server）。
///
/// 句柄可 Clone：落盘是异步的，GUI（只读快照）和连接 supervisor（写完刷新）
/// 可以各持一份，不用共享可变借用。
#[derive(Debug, Clone)]
pub struct ConnectionCatalog<S: Storage> {
    store: S,
    entries: Arc<RwLock<Vec<ConnectionEntry>>>,
}

impl<S: Storage> ConnectionCatalog<S> {
    /// 从存储读目录；记录损坏时返回错误，调用方用 [`Self::empty`] 兜底。
    pub async fn load(store: S) -> Result<Self, String> {
        let entries = match store.load(CATALOG_KEY).await? {
            Some(text) => serde_json::from_str(&text)
                .map_err(|error| format!("解析连接目录失败: {error}"))?,
            None => Vec::new(),
        };
        Ok(Self {
            store,
            entries: Arc::new(RwLock::new(entries)),
        })
    }

    /// 空目录（文件损坏时的兜底）：只丢连接记录，不该让整个应用起不来。
    pub fn empty(store: S) -> Self {
        Self {
            store,
            entries: Arc::new(RwLock::new(Vec::new())),
        }
    }

    /// 当前目录的快照（目录很小，直接拷贝给调用方，避免把锁带出生命周期）。
    pub fn entries(&self) -> Vec<ConnectionEntry> {
        self.write_guard().clone()
    }

    /// 记一条连接结果：展示字段以本次 descriptor 为准，地址与接入方式以本次连接为准。
    ///
    /// `connection_id` 有值时按它匹配（存档直连 / SSH：同一 server 换个入口不会覆盖
    /// 已有的那一条），否则按 `server_id` 匹配（主环境没有接入配置）。
    pub async fn remember(
        &self,
        descriptor: &ServerDescriptor,
        connection_id: Option<&str>,
        host: &str,
    ) -> Result<(), String> {
        let snapshot = {
            let mut entries = self.write_guard();
            let connected_at = Some(crate::clock::now_timestamp());
            let matched = match connection_id {
                Some(id) => entries
                    .iter_mut()
                    .find(|entry| entry.connection_id.as_deref() == Some(id)),
                None => entries
                    .iter_mut()
                    .find(|entry| entry.server_id == descriptor.server_id),
            };
            match matched {
                Some(entry) => {
                    entry.host = host.to_owned();
                    entry.connection_id = connection_id.map(str::to_owned);
                    entry.label = descriptor.label.clone();
                    entry.machine = descriptor.machine.clone();
                    entry.version = Some(descriptor.version.clone());
                    entry.last_connected_at = connected_at;
                }
                None => entries.push(ConnectionEntry {
                    server_id: descriptor.server_id.clone(),
                    host: host.to_owned(),
                    connection_id: connection_id.map(str::to_owned),
                    label: descriptor.label.clone(),
                    machine: descriptor.machine.clone(),
                    version: Some(descriptor.version.clone()),
                    last_connected_at: connected_at,
                }),
            }
            entries.clone()
        };
        self.persist(&snapshot).await
    }

    /// 从目录里删掉某个 server（设置页 Environments 的移除按钮）。
    pub async fn remove(&self, server_id: &str) -> Result<(), String> {
        let snapshot = {
            let mut entries = self.write_guard();
            entries.retain(|entry| entry.server_id != server_id);
            entries.clone()
        };
        self.persist(&snapshot).await
    }

    async fn persist(&self, entries: &[ConnectionEntry]) -> Result<(), String> {
        let text = serde_json::to_string_pretty(entries)
            .map_err(|error| format!("序列化连接目录失败: {error}"))?;
        self.store.save(CATALOG_KEY, &text).await
    }

    /// 锁中毒不该让连接功能整个挂掉：拿回内部数据继续用（写入本身是幂等的）。
    fn write_guard(&self) -> RwLockWriteGuard<'_, Vec<ConnectionEntry>> {
        self.entries.write().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::MemoryStorage;

    fn descriptor(server_id: &str, label: &str) -> ServerDescriptor {
        ServerDescriptor {
            server_id: server_id.into(),
            label: label.into(),
            platform: "linux".into(),
            machine: Some("desktop".into()),
            version: "2027.1.1".into(),
            channel: aacode_contracts::ServerChannel::Stable,
            protocol_version: aacode_contracts::PROTOCOL_VERSION,
            auth: aacode_contracts::AuthPolicy::RemoteReachable,
        }
    }

    #[tokio::test]
    async fn remembers_two_servers_without_overwriting() {
        let store = MemoryStorage::default();
        let catalog = ConnectionCatalog::load(store.clone()).await.unwrap();

        catalog
            .remember(&descriptor("a", "A"), None, "10.0.0.1:19999")
            .await
            .unwrap();
        catalog
            .remember(&descriptor("b", "B"), None, "10.0.0.2:19999")
            .await
            .unwrap();

        let entries = catalog.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].server_id, "a");
        assert_eq!(entries[1].server_id, "b");
        assert!(entries[0].last_connected_at.is_some());

        // 重新读一份：确实落盘了。
        let reloaded = ConnectionCatalog::load(store).await.unwrap();
        assert_eq!(reloaded.entries(), entries);
    }

    #[tokio::test]
    async fn remember_updates_existing_entry() {
        let store = MemoryStorage::default();
        let catalog = ConnectionCatalog::load(store).await.unwrap();
        catalog
            .remember(&descriptor("a", "A"), None, "10.0.0.1:19999")
            .await
            .unwrap();
        catalog
            .remember(&descriptor("a", "A 改名"), None, "10.0.0.9:19999")
            .await
            .unwrap();

        let entries = catalog.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].label, "A 改名");
        assert_eq!(entries[0].host, "10.0.0.9:19999");
    }

    #[tokio::test]
    async fn corrupted_catalog_load_fails_but_empty_is_usable() {
        let store = MemoryStorage::default();
        store.save(CATALOG_KEY, "not json").await.unwrap();
        assert!(ConnectionCatalog::load(store.clone()).await.is_err());

        let catalog = ConnectionCatalog::empty(store);
        catalog
            .remember(&descriptor("a", "A"), None, "10.0.0.1:19999")
            .await
            .unwrap();
        assert_eq!(catalog.entries().len(), 1);
    }

    #[tokio::test]
    async fn remove_drops_only_that_server() {
        let store = MemoryStorage::default();
        let catalog = ConnectionCatalog::load(store).await.unwrap();
        for id in ["a", "b"] {
            catalog
                .remember(&descriptor(id, id), None, "10.0.0.1:19999")
                .await
                .unwrap();
        }
        catalog.remove("a").await.unwrap();

        let entries = catalog.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].server_id, "b");
    }
}
