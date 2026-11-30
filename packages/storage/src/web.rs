//! 浏览器端的 localStorage 实现。
//!
//! 接口同样是异步的，和 native 的文件实现同构；localStorage 本身是同步的，
//! 这里只是把同步调用包进 future（目录很小，不为此引入 IndexedDB 的复杂度，
//! IndexedDB 留给 Web 端接入时的存储实现）。

use crate::Storage;

/// localStorage 存储：item 名是 `{namespace}.{key}`。
#[derive(Debug, Clone)]
pub struct LocalStorage {
    namespace: String,
}

impl LocalStorage {
    pub fn new(namespace: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
        }
    }

    fn item_key(&self, key: &str) -> String {
        format!("{}.{}", self.namespace, key)
    }
}

impl Default for LocalStorage {
    fn default() -> Self {
        Self::new("aacode")
    }
}

impl Storage for LocalStorage {
    async fn load(&self, key: &str) -> Result<Option<String>, String> {
        local_storage()?
            .get_item(&self.item_key(key))
            .map_err(|error| format!("读取 localStorage 失败: {error:?}"))
    }

    async fn save(&self, key: &str, value: &str) -> Result<(), String> {
        local_storage()?
            .set_item(&self.item_key(key), value)
            .map_err(|error| format!("写入 localStorage 失败: {error:?}"))
    }
}

fn local_storage() -> Result<web_sys::Storage, String> {
    web_sys::window()
        .ok_or_else(|| "当前环境没有 window".to_owned())?
        .local_storage()
        .map_err(|error| format!("localStorage 不可用: {error:?}"))?
        .ok_or_else(|| "localStorage 不可用（隐私模式？）".to_owned())
}
