//! 环境缓存：把壳快照与 server 配置按 server 身份落到本地，下次启动先用水合结果渲染。
//!
//! 对齐 t3code 的 `Persistence.EnvironmentCacheStore`：接口在这里，后端由客户端注入
//! （native 的文件存储 / 浏览器的 IndexedDB，见 `aacode_storage`）。
//!
//! 语义：
//!
//! - **只作初值**：缓存先上屏，随后由订阅流纠正；它不冒充事件，也不表示「已同步」。
//! - **按环境隔离**：key 与记录里都带 `environment_id`（即 `ServerDescriptor::environment_id`），
//!   换一台 server 不会读到上一台的列表。
//! - **版本不符就当没读到**：记录带 `schema_version`；开发期不做迁移（见 AGENTS.md），
//!   下一次 save 覆盖它。
//! - **写回去重**：内容没变就不落盘（重连时的 `Snapshot` 往往与缓存一致）。不做节流：
//!   协议里没有会被 server 定期重打的字段（t3code 的 `checkedAt` 那种），去重已够。

use std::future::Future;
use std::sync::{Arc, Mutex};

use aacode_contracts::{ServerConfig, ShellSnapshot, ThreadSnapshot};
use aacode_storage::Storage;
use serde::{Deserialize, Serialize};

/// 缓存格式版本：字段变了就 +1，旧记录直接当没有。
pub const CACHE_SCHEMA_VERSION: u32 = 2;

/// 环境缓存的读写接口。实现由客户端提供（native 文件 / 浏览器 IndexedDB）。
///
/// 异步：浏览器端只有异步存储；native 的文件实现内部同步完成，调用方不用为平台写两套。
pub trait EnvironmentCacheStore {
    /// 读壳快照；没有、版本不符或不属于这台 server 时返回 `Ok(None)`。
    fn load_shell(
        &self,
        environment_id: &str,
    ) -> impl Future<Output = Result<Option<ShellSnapshot>, String>>;

    /// 覆盖写入壳快照。
    fn save_shell(
        &self,
        environment_id: &str,
        snapshot: &ShellSnapshot,
    ) -> impl Future<Output = Result<(), String>>;

    /// 读 server 配置；语义同 [`EnvironmentCacheStore::load_shell`]。
    fn load_server_config(
        &self,
        environment_id: &str,
    ) -> impl Future<Output = Result<Option<ServerConfig>, String>>;

    /// 覆盖写入 server 配置。
    fn save_server_config(
        &self,
        environment_id: &str,
        config: &ServerConfig,
    ) -> impl Future<Output = Result<(), String>>;

    /// 读线程详情快照；对齐 t3code 的线程详情缓存（冷启动先显示缓存）。
    fn load_thread(
        &self,
        environment_id: &str,
        thread_id: &str,
    ) -> impl Future<Output = Result<Option<ThreadSnapshot>, String>>;

    /// 覆盖写入线程详情快照。
    fn save_thread(
        &self,
        environment_id: &str,
        thread_id: &str,
        snapshot: &ThreadSnapshot,
    ) -> impl Future<Output = Result<(), String>>;

    /// 删除线程详情缓存（server 确认删除时调用）。
    fn delete_thread(
        &self,
        environment_id: &str,
        thread_id: &str,
    ) -> impl Future<Output = Result<(), String>>;
}

/// 落盘信封：版本与环境身份随内容一起存，读到不匹配的记录就当作没有。
#[derive(Debug, Serialize, Deserialize)]
struct StoredShell {
    schema_version: u32,
    environment_id: String,
    snapshot: ShellSnapshot,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredServerConfig {
    schema_version: u32,
    environment_id: String,
    config: ServerConfig,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredThreadDetail {
    schema_version: u32,
    environment_id: String,
    thread_id: String,
    snapshot: ThreadSnapshot,
}

/// 把任意 [`Storage`] 变成环境缓存：一份环境一个 key，内容是带版本的信封。
#[derive(Debug, Clone)]
pub struct StorageCacheStore<S> {
    storage: S,
    /// 上次读到 / 写过的内容：写回时相同就不落盘。
    ///
    /// `Arc`：克隆出来的句柄（各客户端把它塞进异步任务）共享同一份去重基准。
    last_shell: Arc<Mutex<Option<ShellSnapshot>>>,
    last_config: Arc<Mutex<Option<ServerConfig>>>,
}

impl<S> StorageCacheStore<S> {
    pub fn new(storage: S) -> Self {
        Self {
            storage,
            last_shell: Arc::new(Mutex::new(None)),
            last_config: Arc::new(Mutex::new(None)),
        }
    }

    /// 壳与配置分两个 key：一个坏了不影响另一个。
    fn shell_key(environment_id: &str) -> String {
        format!("shell.{environment_id}")
    }

    fn config_key(environment_id: &str) -> String {
        format!("server_config.{environment_id}")
    }

    fn thread_key(environment_id: &str, thread_id: &str) -> String {
        format!("thread.{environment_id}.{thread_id}")
    }
}

/// 信封解不出来 / 版本不符 / 环境不符：一律当作没读到，下一次 save 覆盖它。
fn decode<'a, T: Deserialize<'a>>(raw: &'a str, environment_id: &str) -> Option<T>
where
    T: StoredEnvelope,
{
    let stored: T = serde_json::from_str(raw).ok()?;
    (stored.schema_version() == CACHE_SCHEMA_VERSION && stored.environment_id() == environment_id)
        .then_some(stored)
}

/// 信封的公共读取口（两个信封只差载荷类型）。
trait StoredEnvelope {
    fn schema_version(&self) -> u32;
    fn environment_id(&self) -> &str;
}

impl StoredEnvelope for StoredShell {
    fn schema_version(&self) -> u32 {
        self.schema_version
    }

    fn environment_id(&self) -> &str {
        &self.environment_id
    }
}

impl StoredEnvelope for StoredServerConfig {
    fn schema_version(&self) -> u32 {
        self.schema_version
    }

    fn environment_id(&self) -> &str {
        &self.environment_id
    }
}

impl StoredEnvelope for StoredThreadDetail {
    fn schema_version(&self) -> u32 {
        self.schema_version
    }

    fn environment_id(&self) -> &str {
        &self.environment_id
    }
}

impl<S: Storage> EnvironmentCacheStore for StorageCacheStore<S> {
    async fn load_shell(&self, environment_id: &str) -> Result<Option<ShellSnapshot>, String> {
        let Some(raw) = self.storage.load(&Self::shell_key(environment_id)).await? else {
            return Ok(None);
        };
        let Some(snapshot) = decode::<StoredShell>(&raw, environment_id).map(|stored| stored.snapshot)
        else {
            return Ok(None);
        };
        // 记下来：连上后 server 发的第一份快照通常与缓存一致，不该重写一遍。
        *self
            .last_shell
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(snapshot.clone());
        Ok(Some(snapshot))
    }

    async fn save_shell(
        &self,
        environment_id: &str,
        snapshot: &ShellSnapshot,
    ) -> Result<(), String> {
        if self
            .last_shell
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            == Some(snapshot)
        {
            return Ok(());
        }
        let stored = StoredShell {
            schema_version: CACHE_SCHEMA_VERSION,
            environment_id: environment_id.to_owned(),
            snapshot: snapshot.clone(),
        };
        let text = serde_json::to_string(&stored)
            .map_err(|error| format!("序列化环境缓存失败: {error}"))?;
        self.storage
            .save(&Self::shell_key(environment_id), &text)
            .await?;
        *self
            .last_shell
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(snapshot.clone());
        Ok(())
    }

    async fn load_server_config(
        &self,
        environment_id: &str,
    ) -> Result<Option<ServerConfig>, String> {
        let Some(raw) = self
            .storage
            .load(&Self::config_key(environment_id))
            .await?
        else {
            return Ok(None);
        };
        let Some(config) =
            decode::<StoredServerConfig>(&raw, environment_id).map(|stored| stored.config)
        else {
            return Ok(None);
        };
        *self
            .last_config
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(config.clone());
        Ok(Some(config))
    }

    async fn save_server_config(
        &self,
        environment_id: &str,
        config: &ServerConfig,
    ) -> Result<(), String> {
        if self
            .last_config
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            == Some(config)
        {
            return Ok(());
        }
        let stored = StoredServerConfig {
            schema_version: CACHE_SCHEMA_VERSION,
            environment_id: environment_id.to_owned(),
            config: config.clone(),
        };
        let text = serde_json::to_string(&stored)
            .map_err(|error| format!("序列化环境缓存失败: {error}"))?;
        self.storage
            .save(&Self::config_key(environment_id), &text)
            .await?;
        *self
            .last_config
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(config.clone());
        Ok(())
    }

    async fn load_thread(
        &self,
        environment_id: &str,
        thread_id: &str,
    ) -> Result<Option<ThreadSnapshot>, String> {
        let Some(raw) = self
            .storage
            .load(&Self::thread_key(environment_id, thread_id))
            .await?
        else {
            return Ok(None);
        };
        Ok(decode::<StoredThreadDetail>(&raw, environment_id).map(|stored| stored.snapshot))
    }

    async fn save_thread(
        &self,
        environment_id: &str,
        thread_id: &str,
        snapshot: &ThreadSnapshot,
    ) -> Result<(), String> {
        let stored = StoredThreadDetail {
            schema_version: CACHE_SCHEMA_VERSION,
            environment_id: environment_id.to_owned(),
            thread_id: thread_id.to_owned(),
            snapshot: snapshot.clone(),
        };
        let text = serde_json::to_string(&stored)
            .map_err(|error| format!("序列化线程详情缓存失败: {error}"))?;
        self.storage
            .save(&Self::thread_key(environment_id, thread_id), &text)
            .await
    }

    async fn delete_thread(
        &self,
        environment_id: &str,
        thread_id: &str,
    ) -> Result<(), String> {
        // Storage 没有 remove：写空串，decode 失败即当作没读到。
        self.storage
            .save(&Self::thread_key(environment_id, thread_id), "")
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aacode_contracts::{Project, ShellSnapshot};

    fn snapshot(sequence: u64) -> ShellSnapshot {
        ShellSnapshot {
            snapshot_sequence: sequence,
            projects: vec![Project {
                id: "p1".into(),
                path: "/tmp/p1".into(),
                title: "项目".into(),
                created_at: "0".into(),
                repository: None,
                favicon_data: None,
            opened: true,
            }],
            threads: Vec::new(),
            archived_threads: Vec::new(),
        }
    }

    /// 内存存储：够验证信封与去重，不碰文件系统。
    #[derive(Debug, Clone, Default)]
    struct MemoryStorage {
        values: std::sync::Arc<Mutex<std::collections::HashMap<String, String>>>,
        writes: std::sync::Arc<Mutex<usize>>,
    }

    impl MemoryStorage {
        fn put(&self, key: &str, value: &str) {
            self.values
                .lock()
                .unwrap()
                .insert(key.to_owned(), value.to_owned());
        }

        fn writes(&self) -> usize {
            *self.writes.lock().unwrap()
        }
    }

    impl Storage for MemoryStorage {
        async fn load(&self, key: &str) -> Result<Option<String>, String> {
            Ok(self.values.lock().unwrap().get(key).cloned())
        }

        async fn save(&self, key: &str, value: &str) -> Result<(), String> {
            *self.writes.lock().unwrap() += 1;
            self.put(key, value);
            Ok(())
        }
    }

    #[tokio::test]
    async fn shell_round_trip_and_write_dedupe() {
        let storage = MemoryStorage::default();
        let cache = StorageCacheStore::new(storage.clone());

        assert_eq!(cache.load_shell("env-1").await.unwrap(), None);

        let first = snapshot(7);
        cache.save_shell("env-1", &first).await.unwrap();
        assert_eq!(cache.load_shell("env-1").await.unwrap(), Some(first.clone()));

        // 内容没变：不重复落盘。
        cache.save_shell("env-1", &first).await.unwrap();
        assert_eq!(storage.writes(), 1);

        // 内容变了才写。
        cache.save_shell("env-1", &snapshot(8)).await.unwrap();
        assert_eq!(storage.writes(), 2);
    }

    #[tokio::test]
    async fn foreign_or_old_records_are_ignored() {
        let storage = MemoryStorage::default();
        storage.put(
            "shell.env-1",
            r#"{"schema_version":0,"environment_id":"env-1","snapshot":{"snapshot_sequence":1,"projects":[],"threads":[],"archived_threads":[]}}"#,
        );
        storage.put(
            "server_config.env-1",
            r#"{"schema_version":1,"environment_id":"env-2","config":{"agents":[]}}"#,
        );
        let cache = StorageCacheStore::new(storage);

        assert_eq!(cache.load_shell("env-1").await.unwrap(), None);
        assert_eq!(cache.load_server_config("env-1").await.unwrap(), None);
    }

    #[tokio::test]
    async fn config_round_trip() {
        let storage = MemoryStorage::default();
        let cache = StorageCacheStore::new(storage);

        let config = ServerConfig::default();
        assert_eq!(cache.load_server_config("env-1").await.unwrap(), None);
        cache.save_server_config("env-1", &config).await.unwrap();
        assert_eq!(
            cache.load_server_config("env-1").await.unwrap(),
            Some(config)
        );
    }

    #[tokio::test]
    async fn thread_detail_round_trip_and_delete() {
        let storage = MemoryStorage::default();
        let cache = StorageCacheStore::new(storage);
        let snapshot = ThreadSnapshot {
            snapshot_sequence: 7,
            entries: Vec::new(),
        };

        assert_eq!(cache.load_thread("env-1", "s1").await.unwrap(), None);
        cache.save_thread("env-1", "s1", &snapshot).await.unwrap();
        assert_eq!(
            cache.load_thread("env-1", "s1").await.unwrap(),
            Some(snapshot)
        );
        // 环境隔离：另一台 server 读不到。
        assert_eq!(cache.load_thread("env-2", "s1").await.unwrap(), None);
        cache.delete_thread("env-1", "s1").await.unwrap();
        assert_eq!(cache.load_thread("env-1", "s1").await.unwrap(), None);
    }
}
