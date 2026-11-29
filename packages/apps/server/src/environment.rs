//! server 身份与描述端点。
//!
//! 对齐 t3code 的 `/.well-known/t3/environment`：未认证、轻量、配对前可读。
//! server_id 落到配置文件，跨重启稳定；客户端用它做连接目录的 key。

use serde::{Deserialize, Serialize};

pub use aacode_protocol::{PROTOCOL_VERSION, ServerCapabilities, ServerDescriptor};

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
            restrict_permissions(&path); // 旧版本写出的 644 文件在这里纠正
            return Ok(id);
        }
    }
    let id = generate_id();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("创建 {} 失败: {error}", parent.display()))?;
    }
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, &id).map_err(|error| format!("写入 {} 失败: {error}", temp.display()))?;
    std::fs::rename(&temp, &path)
        .map_err(|error| format!("重命名 {} 失败: {error}", path.display()))?;
    restrict_permissions(&path);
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

/// 环境名 = 设备名。优先显式配置，然后 hostname；`HOSTNAME` 是 bash 自己设的
/// 变量，桌面端 spawn 的 server 进程里通常没有，所以还要读 `/etc/hostname`。
fn environment_label() -> String {
    if let Ok(label) = std::env::var("AACODE_SERVER_LABEL") {
        if !label.is_empty() {
            return label;
        }
    }
    if let Ok(label) = std::env::var("HOSTNAME") {
        if !label.is_empty() {
            return label;
        }
    }
    if let Ok(label) = std::fs::read_to_string("/etc/hostname") {
        let label = label.trim();
        if !label.is_empty() {
            return label.to_owned();
        }
    }
    "aacode".to_owned()
}

/// DMI chassis type → t3code 的 EnvironmentMachineKind。
/// 见 SMBIOS 规范：9/10/14 = 笔记本，3/4/6/7/13 = 台式，23+ = 服务器。
fn machine_from_chassis(chassis: &str) -> Option<&'static str> {
    match chassis.trim().parse::<u32>() {
        Ok(9 | 10 | 14) => Some("laptop"),
        Ok(3 | 4 | 6 | 7 | 13) => Some("desktop"),
        Ok(23 | 24 | 25) => Some("server"),
        _ => None,
    }
}

/// 设备类型（不是 OS）：显式配置 > DMI > 图形会话 > 未知（客户端回退 server）。
fn detect_machine() -> Option<String> {
    if let Ok(machine) = std::env::var("AACODE_SERVER_MACHINE") {
        if !machine.is_empty() {
            return Some(machine);
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(chassis) = std::fs::read_to_string("/sys/class/dmi/id/chassis_type") {
            if let Some(kind) = machine_from_chassis(&chassis) {
                return Some(kind.to_owned());
            }
        }
        if std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some() {
            return Some("desktop".to_owned());
        }
        return Some("linux".to_owned());
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

pub fn descriptor() -> Result<ServerDescriptor, String> {
    Ok(ServerDescriptor {
        server_id: load_or_create_server_id()?,
        label: environment_label(),
        platform: std::env::consts::OS.to_owned(),
        machine: detect_machine(),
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
    use super::{generate_id, machine_from_chassis};

    #[test]
    fn chassis_type_maps_to_machine_kind() {
        assert_eq!(machine_from_chassis("10"), Some("laptop"));
        assert_eq!(machine_from_chassis("3"), Some("desktop"));
        assert_eq!(machine_from_chassis("23"), Some("server"));
        assert_eq!(machine_from_chassis("garbage"), None);
    }

    #[test]
    fn generated_id_has_uuid_shape() {
        let id = generate_id();
        let parts: Vec<_> = id.split('-').collect();
        assert_eq!(parts.len(), 5);
        assert_eq!(
            parts.iter().map(|part| part.len()).collect::<Vec<_>>(),
            [8, 4, 4, 4, 12]
        );
        assert!(id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'));
    }
}

/// 长效访问令牌路径：与 server_id 同目录，跨重启稳定；配对码仍是每次启动的短码。
fn token_path() -> Result<std::path::PathBuf, String> {
    if let Some(path) = std::env::var_os("AACODE_SERVER_TOKEN") {
        return Ok(std::path::PathBuf::from(path));
    }
    dirs::config_dir()
        .map(|dir| dir.join("aacode").join("server_token"))
        .ok_or_else(|| "无法定位配置目录".into())
}

/// 读已有令牌；没有就生成并原子落盘。客户端拿到后可保存用于自动重连。
pub fn load_or_create_access_token() -> Result<String, String> {
    let path = token_path()?;
    if path.exists() {
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("读取 {} 失败: {error}", path.display()))?;
        let token = text.trim().to_owned();
        if !token.is_empty() {
            restrict_permissions(&path);
            return Ok(token);
        }
    }
    let token = format!(
        "{:032x}{:032x}",
        rand::random::<u128>(),
        rand::random::<u128>()
    );
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("创建 {} 失败: {error}", parent.display()))?;
    }
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, &token)
        .map_err(|error| format!("写入 {} 失败: {error}", temp.display()))?;
    std::fs::rename(&temp, &path)
        .map_err(|error| format!("重命名 {} 失败: {error}", path.display()))?;
    restrict_permissions(&path);
    Ok(token)
}

/// 令牌/身份文件只给当前用户读写（同机其它用户不能拿 token 冒充）。
#[cfg(unix)]
fn restrict_permissions(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &std::path::Path) {}

/// 本机引导文件路径。
fn local_bootstrap_path() -> Result<std::path::PathBuf, String> {
    if let Some(path) = std::env::var_os("AACODE_LOCAL_SERVER") {
        return Ok(std::path::PathBuf::from(path));
    }
    dirs::config_dir()
        .map(|dir| dir.join("aacode").join("local_server.json"))
        .ok_or_else(|| "无法定位配置目录".into())
}

/// server 启动成功后写引导文件：GUI 同机自动连接只读这里，
/// 不会误连默认端口上的其它服务。
pub fn write_local_bootstrap(server_id: &str, host: &str, token: &str) -> Result<(), String> {
    use aacode_protocol::LocalBootstrap;

    let path = local_bootstrap_path()?;
    let bootstrap = LocalBootstrap {
        server_id: server_id.to_owned(),
        host: host.to_owned(),
        token: token.to_owned(),
    };
    let text = serde_json::to_string_pretty(&bootstrap)
        .map_err(|error| format!("序列化引导文件失败: {error}"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("创建 {} 失败: {error}", parent.display()))?;
    }
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, text)
        .map_err(|error| format!("写入 {} 失败: {error}", temp.display()))?;
    std::fs::rename(&temp, &path)
        .map_err(|error| format!("重命名 {} 失败: {error}", path.display()))?;
    restrict_permissions(&path);
    Ok(())
}
