//! 单元测试用的内存存储：只存在于测试构建，不进公开 API。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use aacode_storage::Storage;

/// 进程内存储；Clone 共享同一份数据，便于「重新 load 一次」验证落盘。
#[derive(Debug, Clone, Default)]
pub struct MemoryStorage {
    data: Arc<Mutex<BTreeMap<String, String>>>,
}

impl MemoryStorage {
    fn guard(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, String>> {
        self.data.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Storage for MemoryStorage {
    async fn load(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.guard().get(key).cloned())
    }

    async fn save(&self, key: &str, value: &str) -> Result<(), String> {
        self.guard().insert(key.to_owned(), value.to_owned());
        Ok(())
    }
}
