//! 连接目录：本地记住「连过哪些环境」，每台环境带若干条到达路由。
//!
//! 目录不是 source of truth，只是客户端缓存；里面**只有展示字段**，
//! 凭据在 [`crate::Credentials`] 里，两者分开落盘、分开读写（需求 R8）。
//! 目录损坏时不阻断启动：调用方用 [`ConnectionCatalog::empty`] 兜底（需求 R10）。

use std::sync::{Arc, PoisonError, RwLock, RwLockWriteGuard};

use aacode_contracts::ServerDescriptor;
use aacode_storage::Storage;

use crate::environment::{Environment, EnvironmentRoute};
use crate::target::{ConnectionTarget, classify_host};

/// 连接目录在存储里的 key。
///
/// 从 `connections` 改为 `environments`：目录结构换成「环境 + 路由」，
/// 旧文件不再尝试解析（本仓库还没有标准版，不做兼容层）。
pub const CATALOG_KEY: &str = "environments";

/// 客户端本地的连接目录（多环境，每个环境多条路由）。
///
/// 句柄可 Clone：落盘是异步的，GUI（只读快照）和连接 supervisor（写完刷新）
/// 可以各持一份，不用共享可变借用。
#[derive(Debug, Clone)]
pub struct ConnectionCatalog<S: Storage> {
    store: S,
    environments: Arc<RwLock<Vec<Environment>>>,
}

impl<S: Storage> ConnectionCatalog<S> {
    /// 从存储读目录；记录损坏时返回错误，调用方用 [`Self::empty`] 兜底。
    pub async fn load(store: S) -> Result<Self, String> {
        let environments = match store.load(CATALOG_KEY).await? {
            Some(text) => serde_json::from_str(&text)
                .map_err(|error| format!("解析连接目录失败: {error}"))?,
            None => Vec::new(),
        };
        Ok(Self {
            store,
            environments: Arc::new(RwLock::new(environments)),
        })
    }

    /// 空目录（文件损坏时的兜底）：只丢连接记录，不该让整个应用起不来。
    pub fn empty(store: S) -> Self {
        Self {
            store,
            environments: Arc::new(RwLock::new(Vec::new())),
        }
    }

    /// 当前目录的快照（目录很小，直接拷贝给调用方，避免把锁带出生命周期）。
    pub fn entries(&self) -> Vec<Environment> {
        self.write_guard().clone()
    }

    /// 记一条连接结果：展示字段以本次 descriptor 为准，路由按到达方式 upsert。
    ///
    /// 同一台 server 的多条路由（主环境 / 存档直连 / SSH / relay）落在同一条
    /// `Environment` 下，不会互相覆盖；同一路由重复连上只刷新 `last_ok_at`。
    pub async fn remember(
        &self,
        descriptor: &ServerDescriptor,
        connection_id: Option<&str>,
        host: &str,
    ) -> Result<(), String> {
        let target = match connection_id {
            Some(id) => ConnectionTarget::bearer(id),
            None => ConnectionTarget::primary(host),
        };
        let snapshot = {
            let mut entries = self.write_guard();
            let connected_at = Some(crate::clock::now_timestamp());
            let matched = entries
                .iter_mut()
                .find(|entry| entry.environment_id == descriptor.environment.environment_id);
            match matched {
                Some(entry) => {
                    entry.label = descriptor.environment.label.clone();
                    entry.machine = descriptor.environment.machine.clone();
                    entry.version = Some(descriptor.environment.version.clone());
                    entry.last_connected_at = connected_at.clone();
                    upsert_route(entry, target, host, connected_at);
                }
                None => {
                    let mut entry = Environment {
                        environment_id: descriptor.environment.environment_id.clone(),
                        label: descriptor.environment.label.clone(),
                        machine: descriptor.environment.machine.clone(),
                        version: Some(descriptor.environment.version.clone()),
                        last_connected_at: connected_at.clone(),
                        routes: Vec::new(),
                    };
                    upsert_route(&mut entry, target, host, connected_at);
                    entries.push(entry);
                }
            }
            entries.clone()
        };
        self.persist(&snapshot).await
    }

    /// 从目录里删掉某台环境（设置页 Environments 的移除按钮）。
    pub async fn remove(&self, environment_id: &str) -> Result<(), String> {
        let snapshot = {
            let mut entries = self.write_guard();
            entries.retain(|entry| entry.environment_id != environment_id);
            entries.clone()
        };
        self.persist(&snapshot).await
    }

    async fn persist(&self, entries: &[Environment]) -> Result<(), String> {
        let text = serde_json::to_string_pretty(entries)
            .map_err(|error| format!("序列化连接目录失败: {error}"))?;
        self.store.save(CATALOG_KEY, &text).await
    }

    /// 锁中毒不该让连接功能整个挂掉：拿回内部数据继续用（写入本身是幂等的）。
    fn write_guard(&self) -> RwLockWriteGuard<'_, Vec<Environment>> {
        self.environments
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// 按到达方式 upsert 一条路由；`host` 是本次实际连上的地址（直连类才有意义）。
fn upsert_route(
    entry: &mut Environment,
    target: ConnectionTarget,
    host: &str,
    connected_at: Option<String>,
) {
    // 主环境只有一个入口：地址变了就更新同一条路由，而不是多出一条。
    let kind = target.route_kind().or(Some(classify_host(host)));
    let slot = entry.routes.iter_mut().find(|route| {
        route.target == target
            || matches!(
                (&route.target, &target),
                (ConnectionTarget::Primary { .. }, ConnectionTarget::Primary { .. })
            )
    });
    match slot {
        Some(route) => {
            route.target = target;
            route.host = Some(host.to_owned());
            route.kind = kind;
            route.last_ok_at = connected_at;
        }
        None => entry.routes.push(EnvironmentRoute {
            target,
            host: Some(host.to_owned()),
            kind,
            last_ok_at: connected_at,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RouteKind;
    use crate::test_support::MemoryStorage;

    fn descriptor(environment_id: &str, label: &str) -> ServerDescriptor {
        ServerDescriptor {
            environment: aacode_contracts::ExecutionEnvironmentDescriptor {
                environment_id: environment_id.into(),
                label: label.into(),
                platform: "linux".into(),
                machine: Some("desktop".into()),
                version: "2027.1.1".into(),
                channel: aacode_contracts::ServerChannel::Stable,
                protocol_version: aacode_contracts::PROTOCOL_VERSION,
            },
            auth: aacode_contracts::ServerAuthDescriptor::default(),
        }
    }

    #[tokio::test]
    async fn remembers_two_environments_without_overwriting() {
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
        assert_eq!(entries[0].environment_id, "a");
        assert_eq!(entries[0].primary_host(), "10.0.0.1:19999");
        assert!(entries[0].last_connected_at.is_some());

        let reloaded = ConnectionCatalog::load(store).await.unwrap();
        assert_eq!(reloaded.entries(), entries);
    }

    /// 同一台 server 的主环境与存档直连落在同一条目录项下，互不覆盖。
    #[tokio::test]
    async fn one_environment_keeps_multiple_routes() {
        let store = MemoryStorage::default();
        let catalog = ConnectionCatalog::load(store).await.unwrap();
        let descriptor = descriptor("a", "A");

        catalog
            .remember(&descriptor, None, "10.0.0.1:19999")
            .await
            .unwrap();
        catalog
            .remember(&descriptor, Some("conn-1"), "192.168.1.9:19999")
            .await
            .unwrap();

        let entries = catalog.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].routes.len(), 2);
        assert!(entries[0].route_for_host("10.0.0.1:19999").is_some());
        assert!(entries[0].route_for_host("192.168.1.9:19999").is_some());
        assert_eq!(
            entries[0]
                .route_for_connection("conn-1")
                .unwrap()
                .kind,
            Some(RouteKind::Lan)
        );

        // 同一路由重复连上：只刷新，不新增。
        catalog
            .remember(&descriptor, Some("conn-1"), "192.168.1.9:19999")
            .await
            .unwrap();
        assert_eq!(catalog.entries()[0].routes.len(), 2);
    }

    #[tokio::test]
    async fn remember_updates_existing_environment() {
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
        // 主环境换了地址：同一条路由被更新，而不是多出一条。
        assert_eq!(entries[0].routes.len(), 1);
        assert_eq!(entries[0].primary_host(), "10.0.0.9:19999");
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
    async fn remove_drops_only_that_environment() {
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
        assert_eq!(entries[0].environment_id, "b");
    }
}
