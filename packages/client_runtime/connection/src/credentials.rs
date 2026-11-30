//! 凭据库：`connection_id` → 长效凭据。
//!
//! key 是接入配置 id（[`crate::ConnectionId`]）：存档直连与 SSH 各有一份凭据，
//! 同一台 server 用不同方式接入互不覆盖。**主环境的凭据不落库**——它由宿主 / 页面
//! 每次通过引导文件提供（例如同机 `local_server.json` 里的引导令牌）。
//!
//! 和展示字段分开放（需求 R8）：目录（[`crate::ConnectionCatalog`]）里没有令牌，
//! 这里只有令牌。两者落在不同的 key / 文件里，导出目录不会顺带泄漏凭据。
//! 凭据是按客户端发放的（server 在认证成功后下发），撤销由 server 侧决定。

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock, RwLockWriteGuard};

use aacode_storage::Storage;

/// 凭据库在存储里的 key。
pub const CREDENTIALS_KEY: &str = "credentials";

/// 本地凭据库。
///
/// 句柄可 Clone（和目录一样），读写都只碰自己那份 key。
#[derive(Debug, Clone)]
pub struct Credentials<S: Storage> {
    store: S,
    tokens: Arc<RwLock<BTreeMap<String, String>>>,
}

impl<S: Storage> Credentials<S> {
    /// 从存储读凭据；记录损坏时返回错误，调用方用 [`Self::empty`] 兜底
    /// （代价只是需要重新配对一次）。
    pub async fn load(store: S) -> Result<Self, String> {
        let tokens = match store.load(CREDENTIALS_KEY).await? {
            Some(text) => serde_json::from_str(&text)
                .map_err(|error| format!("解析凭据库失败: {error}"))?,
            None => BTreeMap::new(),
        };
        Ok(Self {
            store,
            tokens: Arc::new(RwLock::new(tokens)),
        })
    }

    pub fn empty(store: S) -> Self {
        Self {
            store,
            tokens: Arc::new(RwLock::new(BTreeMap::new())),
        }
    }

    /// 取某份接入配置的凭据。返回 owned 字符串，方便调用方离开锁再用。
    pub fn token(&self, connection_id: &str) -> Option<String> {
        self.write_guard().get(connection_id).cloned()
    }

    /// 认证成功后保存 server 下发的长效凭据（按接入配置 id 落库）。
    pub async fn set(&self, connection_id: &str, token: &str) -> Result<(), String> {
        let snapshot = {
            let mut tokens = self.write_guard();
            tokens.insert(connection_id.to_owned(), token.to_owned());
            tokens.clone()
        };
        self.persist(&snapshot).await
    }

    /// 撤销 / 移除某份接入配置的本地凭据。
    pub async fn remove(&self, connection_id: &str) -> Result<(), String> {
        let snapshot = {
            let mut tokens = self.write_guard();
            tokens.remove(connection_id);
            tokens.clone()
        };
        self.persist(&snapshot).await
    }

    async fn persist(&self, tokens: &BTreeMap<String, String>) -> Result<(), String> {
        let text = serde_json::to_string_pretty(tokens)
            .map_err(|error| format!("序列化凭据库失败: {error}"))?;
        self.store.save(CREDENTIALS_KEY, &text).await
    }

    fn write_guard(&self) -> RwLockWriteGuard<'_, BTreeMap<String, String>> {
        self.tokens.write().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::MemoryStorage;

    #[tokio::test]
    async fn stores_and_reloads_tokens() {
        let store = MemoryStorage::default();
        let credentials = Credentials::load(store.clone()).await.unwrap();
        assert_eq!(credentials.token("s"), None);

        credentials.set("s", "secret").await.unwrap();

        let reloaded = Credentials::load(store).await.unwrap();
        assert_eq!(reloaded.token("s").as_deref(), Some("secret"));
    }

    #[tokio::test]
    async fn remove_forgets_only_that_server() {
        let store = MemoryStorage::default();
        let credentials = Credentials::load(store).await.unwrap();
        credentials.set("a", "ta").await.unwrap();
        credentials.set("b", "tb").await.unwrap();

        credentials.remove("a").await.unwrap();

        assert_eq!(credentials.token("a"), None);
        assert_eq!(credentials.token("b").as_deref(), Some("tb"));
    }

    #[tokio::test]
    async fn corrupted_file_falls_back_to_empty() {
        let store = MemoryStorage::default();
        store.save(CREDENTIALS_KEY, "not json").await.unwrap();
        assert!(Credentials::load(store.clone()).await.is_err());

        let credentials = Credentials::empty(store);
        assert_eq!(credentials.token("s"), None);
    }
}
