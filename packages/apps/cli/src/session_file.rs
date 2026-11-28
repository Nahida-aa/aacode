//! 本地 session 记录：agent 给的 session id + 启动命令 + cwd。
//!
//! 不规定格式，应用层自己读写。一个名字一个 JSON 文件。

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SessionRecord {
    pub agent_command: String,
    pub session_id: String,
    pub cwd: String,
}

fn dir() -> PathBuf {
    std::env::var_os("AACODE_SESSIONS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::config_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("aacode/sessions")
        })
}

fn path(name: &str) -> Result<PathBuf, String> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(format!("非法的 session 名 `{name}`（只允许字母数字 ._-）"));
    }
    Ok(dir().join(format!("{name}.json")))
}

pub fn load(name: &str) -> Result<Option<SessionRecord>, String> {
    let path = path(name)?;
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|error| format!("读取 {} 失败: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("读取 {} 失败: {error}", path.display())),
    }
}

pub fn save(name: &str, record: &SessionRecord) -> Result<(), String> {
    let path = path(name)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let text = serde_json::to_string_pretty(record).map_err(|error| error.to_string())?;
    std::fs::write(&path, text).map_err(|error| error.to_string())
}

pub fn cwd_string(cwd: &Path) -> String {
    cwd.to_string_lossy().into_owned()
}
