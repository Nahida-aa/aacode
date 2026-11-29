//! server 身份与描述端点。
//!
//! 对齐 t3code 的 `/.well-known/t3/environment`：未认证、轻量、配对前可读。
//! server_id 落到配置文件，跨重启稳定；客户端用它做连接目录的 key。

use serde::{Deserialize, Serialize};

/// client↔server 协议版本。不兼容时客户端应明确报错，不猜。
pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerCapabilities {
    /// 能列出已配置的 agent 并查询其会话。
    pub agents: bool,
    pub session_import: bool,
    pub session_fork: bool,
    pub steering: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerDescriptor {
    pub server_id: String,
    pub label: String,
    pub platform: String,
    pub version: String,
    pub protocol_version: u32,
    pub capabilities: ServerCapabilities,
}

/// 身份文件路径：`$AACODE_SERVER_ID` 或 `{config_dir}/aacode/server_id`。
fn id_path() -> Result<std::path::PathBuf, String> {
    if let Some(path) = std::env::var_os("AACODE_SERVER_ID") {
        return Ok(std::path::PathBuf::from(path));
    }
    dirs::config_dir()
        .map(|dir| dir.join("aacode").join("server_id"))
        .ok_or_else(|| "无法定位配置目录".into())
}

/// 读已有 id；不存在则生成并用「写临时文件 + rename」原子落盘。
pub fn load_or_create_server_id() -> Result<String, String> {
    let path = id_path()?;
    if path.exists() {
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("读取 {} 失败: {error}", path.display()))?;
        let id = text.trim().to_owned();
        if !id.is_empty() {
            return Ok(id);
        }
    }
    let id = generate_id();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("创建 {} 失败: {error}", parent.display()))?;
    }
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, &id)
        .map_err(|error| format!("写入 {} 失败: {error}", temp.display()))?;
    std::fs::rename(&temp, &path)
        .map_err(|error| format!("重命名 {} 失败: {error}", path.display()))?;
    Ok(id)
}

fn generate_id() -> String {
    let value = rand::random::<u128>();
    let hex = format!("{value:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32],
    )
}

pub fn descriptor() -> Result<ServerDescriptor, String> {
    Ok(ServerDescriptor {
        server_id: load_or_create_server_id()?,
        label: std::env::var("AACODE_SERVER_LABEL")
            .unwrap_or_else(|_| std::env::var("HOSTNAME").unwrap_or_else(|_| "aacode".into())),
        platform: std::env::consts::OS.to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol_version: PROTOCOL_VERSION,
        capabilities: ServerCapabilities {
            agents: true,
            session_import: true,
            session_fork: true,
            steering: true,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::generate_id;

    #[test]
    fn generated_id_has_uuid_shape() {
        let id = generate_id();
        let parts: Vec<_> = id.split('-').collect();
        assert_eq!(parts.len(), 5);
        assert_eq!(parts.iter().map(|part| part.len()).collect::<Vec<_>>(), [8, 4, 4, 4, 12]);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'));
    }
}
