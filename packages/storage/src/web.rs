//! 浏览器端的 IndexedDB 实现（需求 R9）。
//!
//! IndexedDB 只有异步接口，正好对应 [`Storage`] 的异步形状：页面加载时读目录
//! 不会阻塞主线程。早期的 localStorage 实现（同步 API + 假 future）已按
//! 「不留兼容层」直接删掉，目录/凭据的 key 语义不变（`{namespace}.{key}`）。
//!
//! 一个数据库、一个 object store：目录与凭据是不同 key，不是不同 store——
//! 分开存储靠的是 runtime 侧的 key 与结构（R8），不是这里的物理布局。

use std::cell::RefCell;
use std::rc::Rc;

use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{IdbDatabase, IdbOpenDbRequest, IdbRequest, IdbTransactionMode};

use crate::Storage;

/// 数据库名（t3code 用 `t3code:connection-runtime`，这里用产品名）。
const DATABASE: &str = "aacode";
/// object store 名：只存 key → 一段文本。
const STORE: &str = "kv";
const DATABASE_VERSION: u32 = 1;

/// IndexedDB 存储：item key 是 `{namespace}.{key}`。
#[derive(Debug, Clone)]
pub struct IndexedDbStorage {
    namespace: String,
    /// 打开过的连接：IndexedDB 的连接是长生命周期的，不要每次读写都 open。
    database: Rc<RefCell<Option<IdbDatabase>>>,
}

impl IndexedDbStorage {
    pub fn new(namespace: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            database: Rc::new(RefCell::new(None)),
        }
    }

    fn item_key(&self, key: &str) -> String {
        format!("{}.{}", self.namespace, key)
    }

    async fn database(&self) -> Result<IdbDatabase, String> {
        if let Some(database) = self.database.borrow().as_ref() {
            return Ok(database.clone());
        }
        let database = open().await?;
        *self.database.borrow_mut() = Some(database.clone());
        Ok(database)
    }
}

impl Default for IndexedDbStorage {
    fn default() -> Self {
        Self::new("aacode")
    }
}

impl Storage for IndexedDbStorage {
    async fn load(&self, key: &str) -> Result<Option<String>, String> {
        let store = self
            .database()
            .await?
            .transaction_with_str_and_mode(STORE, IdbTransactionMode::Readonly)
            .map_err(|error| format!("打开 IndexedDB 事务失败: {}", error_text(&error)))?
            .object_store(STORE)
            .map_err(|error| format!("读取 IndexedDB store 失败: {}", error_text(&error)))?;
        let request = store
            .get(&JsValue::from_str(&self.item_key(key)))
            .map_err(|error| format!("读取 {key} 失败: {}", error_text(&error)))?;
        let value = JsFuture::from(request_promise(&request))
            .await
            .map_err(|error| error_text(&error))?;
        // 不存在的 key 返回 undefined，不是错误。
        Ok(if value.is_undefined() || value.is_null() {
            None
        } else {
            value.as_string()
        })
    }

    async fn save(&self, key: &str, value: &str) -> Result<(), String> {
        let store = self
            .database()
            .await?
            .transaction_with_str_and_mode(STORE, IdbTransactionMode::Readwrite)
            .map_err(|error| format!("打开 IndexedDB 事务失败: {}", error_text(&error)))?
            .object_store(STORE)
            .map_err(|error| format!("读取 IndexedDB store 失败: {}", error_text(&error)))?;
        let request = store
            .put_with_key(
                &JsValue::from_str(value),
                &JsValue::from_str(&self.item_key(key)),
            )
            .map_err(|error| format!("写入 {key} 失败: {}", error_text(&error)))?;
        JsFuture::from(request_promise(&request))
            .await
            .map_err(|error| error_text(&error))?;
        Ok(())
    }
}

/// 打开（必要时创建）数据库与 object store。
async fn open() -> Result<IdbDatabase, String> {
    let factory = web_sys::window()
        .ok_or_else(|| "当前环境没有 window".to_owned())?
        .indexed_db()
        .map_err(|error| format!("读取 indexedDB 失败: {}", error_text(&error)))?
        .ok_or_else(|| "IndexedDB 不可用（隐私模式？）".to_owned())?;

    let request = factory
        .open_with_u32(DATABASE, DATABASE_VERSION)
        .map_err(|error| format!("打开 IndexedDB 失败: {}", error_text(&error)))?;

    // 首次打开时建 store；已存在就什么都不做（升级只在版本变化时发生）。
    let on_upgrade = Closure::once_into_js(move |event: web_sys::Event| {
        let Some(target) = event.target() else {
            return;
        };
        let Ok(request) = target.dyn_into::<IdbOpenDbRequest>() else {
            return;
        };
        let Ok(database) = request.result().and_then(|value| {
            value
                .dyn_into::<IdbDatabase>()
                .map_err(|_| JsValue::from_str("open 请求的结果不是数据库"))
        }) else {
            return;
        };
        if !database.object_store_names().contains(STORE) {
            let _ = database.create_object_store(STORE);
        }
    });
    request.set_onupgradeneeded(Some(on_upgrade.unchecked_ref()));

    let value = JsFuture::from(request_promise(&request))
        .await
        .map_err(|error| error_text(&error))?;
    value
        .dyn_into::<IdbDatabase>()
        .map_err(|_| "IndexedDB 返回的不是数据库".to_owned())
}

/// 把 `IdbRequest` 包成 Promise：IndexedDB 的回调接口不是 Promise，只能桥一次。
///
/// 成功时用 `request.result` 兑现，失败时用错误文案拒绝；闭包交给 JS 持有
/// （`once_into_js` 在被调用后自行释放）。
fn request_promise(request: &IdbRequest) -> js_sys::Promise {
    let request = request.clone();
    js_sys::Promise::new(&mut move |resolve, reject| {
        let success = request.clone();
        let failure = request.clone();
        let on_success = Closure::once_into_js(move |_: web_sys::Event| {
            let value = success.result().unwrap_or(JsValue::UNDEFINED);
            let _ = resolve.call1(&JsValue::UNDEFINED, &value);
        });
        let on_error = Closure::once_into_js(move |_: web_sys::Event| {
            let message = request_error(&failure);
            let _ = reject.call1(&JsValue::UNDEFINED, &JsValue::from_str(&message));
        });
        request.set_onsuccess(Some(on_success.unchecked_ref()));
        request.set_onerror(Some(on_error.unchecked_ref()));
    })
}

fn request_error(request: &IdbRequest) -> String {
    request
        .error()
        .ok()
        .flatten()
        .map(|error| error_text(&error))
        .unwrap_or_else(|| "IndexedDB 请求失败".to_owned())
}

fn error_text(error: &JsValue) -> String {
    if let Some(exception) = error.dyn_ref::<web_sys::DomException>() {
        return exception.message();
    }
    error
        .as_string()
        .unwrap_or_else(|| format!("{error:?}"))
}
