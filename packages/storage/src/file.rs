//! native 端的文件实现：一个 key 一个 JSON 文件。
//!
//! 目录很小（几条记录），单次读写就是本地小文件 IO，所以异步接口内部用
//! `std::fs` 直接做完——不依赖 tokio runtime 的文件驱动，同步的启动路径
//! （桌面端 boot）也能读。写入走「临时文件 + rename」，避免读到半截 JSON。

use std::path::{Path, PathBuf};

use crate::Storage;

/// 文件存储：所有 key 落在调用方给的根目录下。
///
/// 根目录由宿主决定（桌面端是 `--user-data-dir` 改写后的 home，CLI 是
/// `aacode_config::home()`），存储层不自己猜。
#[derive(Debug, Clone)]
pub struct FileStorage {
    root: PathBuf,
}

impl FileStorage {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path(&self, key: &str) -> PathBuf {
        // key 是代码里的常量（connections / credentials），不该来自用户输入。
        debug_assert!(
            !key.contains(['/', '\\']),
            "存储 key 不能带路径分隔符: {key}"
        );
        self.root.join(format!("{key}.json"))
    }
}

impl Storage for FileStorage {
    async fn load(&self, key: &str) -> Result<Option<String>, String> {
        let path = self.path(key);
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("读取 {} 失败: {error}", path.display())),
        }
    }

    async fn save(&self, key: &str, value: &str) -> Result<(), String> {
        let path = self.path(key);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建 {} 失败: {error}", parent.display()))?;
        }
        // 临时文件必须每进程唯一：固定名字会让并发写入（多实例/并行测试）
        // 互相截断，rename 之后得到一个半截的 JSON。
        let temp = path.with_file_name(format!(".{key}.{}.tmp", std::process::id()));
        std::fs::write(&temp, value)
            .map_err(|error| format!("写入 {} 失败: {error}", temp.display()))?;
        restrict_permissions(&temp);
        std::fs::rename(&temp, &path)
            .map_err(|error| format!("重命名 {} 失败: {error}", path.display()))?;
        restrict_permissions(&path);
        Ok(())
    }
}

/// 目录与凭据都可能含令牌信息，权限尽量收紧到 0600。
#[cfg(unix)]
fn restrict_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn round_trip_and_missing_key() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStorage::new(dir.path());

        assert_eq!(store.load("connections").await.unwrap(), None);

        store.save("connections", "[]").await.unwrap();
        assert_eq!(
            store.load("connections").await.unwrap().as_deref(),
            Some("[]")
        );
    }

    #[tokio::test]
    async fn overwrites_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStorage::new(dir.path());
        store.save("credentials", "{}").await.unwrap();
        store.save("credentials", r#"{"s":"t"}"#).await.unwrap();

        assert_eq!(
            store.load("credentials").await.unwrap().as_deref(),
            Some(r#"{"s":"t"}"#)
        );
        // 不留临时文件。
        let leftovers = std::fs::read_dir(dir.path())
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .is_ok_and(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            })
            .count();
        assert_eq!(leftovers, 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn saved_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let store = FileStorage::new(dir.path());
        store.save("credentials", "{}").await.unwrap();

        let mode = std::fs::metadata(dir.path().join("credentials.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}
