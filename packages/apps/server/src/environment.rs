//! server 身份与描述端点。
//!
//! 对齐 t3code 的 `/.well-known/t3/environment`：未认证、轻量、配对前可读。
//! server_id 落到配置文件，跨重启稳定；客户端用它做连接目录的 key。

use serde::{Deserialize, Serialize};

pub use aacode_protocol::{PROTOCOL_VERSION, ServerCapabilities, ServerChannel, ServerDescriptor};

/// 身份文件路径：`$AACODE_SERVER_ID` 或 `{home}/server_id`。
fn id_path() -> Result<std::path::PathBuf, String> {
    if let Some(path) = std::env::var_os("AACODE_SERVER_ID") {
        return Ok(std::path::PathBuf::from(path));
    }
    Ok(aacode_config::home().join("server_id"))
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

fn normalize_label(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// `/etc/machine-info` 里的 `PRETTY_HOSTNAME="..."`，与 t3code 同款解析。
fn pretty_hostname_from_machine_info(text: &str) -> Option<String> {
    for line in text.lines() {
        if let Some((key, value)) = line.split_once('=') {
            if key.trim() == "PRETTY_HOSTNAME" {
                return normalize_label(value.trim().trim_matches('"'));
            }
        }
    }
    None
}

fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new(program)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    normalize_label(&String::from_utf8_lossy(&output.stdout))
}

/// 友好机器名：macOS 用 ComputerName，Linux 用 PRETTY_HOSTNAME / hostnamectl。
fn friendly_label() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        command_output("scutil", &["--get", "ComputerName"])
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(text) = std::fs::read_to_string("/etc/machine-info") {
            if let Some(value) = pretty_hostname_from_machine_info(&text) {
                return Some(value);
            }
        }
        command_output("hostnamectl", &["--pretty"])
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

fn kernel_release() -> String {
    std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default()
}

fn is_wsl(kernel: &str) -> bool {
    kernel.to_ascii_lowercase().contains("microsoft")
}

/// 环境名 = 设备名。优先级对齐 t3code：
/// 显式配置 > 友好机器名 > hostname（WSL 加发行版后缀）> /etc/hostname > aacode。
fn environment_label() -> String {
    if let Ok(label) = std::env::var("AACODE_SERVER_LABEL") {
        if let Some(label) = normalize_label(&label) {
            return label;
        }
    }
    if let Some(label) = friendly_label() {
        return label;
    }
    if let Ok(label) = std::env::var("HOSTNAME") {
        if let Some(label) = normalize_label(&label) {
            return if is_wsl(&kernel_release()) {
                let distro = std::env::var("WSL_DISTRO_NAME").unwrap_or_default();
                if distro.is_empty() {
                    format!("{label} WSL")
                } else {
                    format!("{label} WSL ({distro})")
                }
            } else {
                label
            };
        }
    }
    if let Ok(label) = std::fs::read_to_string("/etc/hostname") {
        if let Some(label) = normalize_label(&label) {
            return label;
        }
    }
    "aacode".to_owned()
}

/// DMI chassis type → t3code 的 EnvironmentMachineKind（同款映射表）。
fn machine_from_chassis(chassis: &str) -> Option<&'static str> {
    match chassis.trim().parse::<u32>() {
        Ok(3 | 4 | 5 | 6 | 7 | 13 | 15 | 16) => Some("desktop"),
        Ok(8 | 9 | 10 | 14 | 31) => Some("laptop"),
        Ok(17 | 18 | 19 | 20 | 21 | 22 | 23 | 24 | 28) => Some("server"),
        _ => None,
    }
}

/// 虚拟化厂商标记 → cloud（t3code VIRTUALIZATION_MARKERS 同款）。
const VIRTUALIZATION_MARKERS: &[&str] = &[
    "qemu",
    "kvm",
    "bochs",
    "vmware",
    "virtualbox",
    "innotek",
    "xen",
    "parallels",
    "amazon ec2",
    "google compute engine",
    "digitalocean",
    "hetzner",
    "linode",
    "vultr",
    "scaleway",
    "openstack",
    "virtual machine",
];

/// DMI 先判云主机，再回落到 chassis type。
fn machine_from_dmi(vendor: &str, product: &str, chassis: Option<&str>) -> Option<&'static str> {
    let identity = format!("{vendor} {product}").to_ascii_lowercase();
    if VIRTUALIZATION_MARKERS
        .iter()
        .any(|marker| identity.contains(marker))
    {
        return Some("cloud");
    }
    chassis.and_then(machine_from_chassis)
}

/// 设备类型（不是 OS）：显式配置 > WSL > DMI（云/机箱）> 图形会话 > linux。
fn detect_machine() -> Option<String> {
    if let Ok(machine) = std::env::var("AACODE_SERVER_MACHINE") {
        if !machine.is_empty() {
            return Some(machine);
        }
    }
    #[cfg(target_os = "linux")]
    {
        // WSL 2 在 DMI 里表现为 Hyper-V VM，必须先识别，否则会误判成 cloud。
        if is_wsl(&kernel_release()) {
            return Some("linux".to_owned());
        }
        let vendor = std::fs::read_to_string("/sys/class/dmi/id/sys_vendor").unwrap_or_default();
        let product = std::fs::read_to_string("/sys/class/dmi/id/product_name").unwrap_or_default();
        let chassis = std::fs::read_to_string("/sys/class/dmi/id/chassis_type").ok();
        if let Some(kind) = machine_from_dmi(&vendor, &product, chassis.as_deref()) {
            return Some(kind.to_owned());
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

/// 发布通道：`AACODE_CHANNEL=stable|dev` 显式指定，否则 debug 构建按 dev、release 按 stable。
fn channel() -> ServerChannel {
    match std::env::var("AACODE_CHANNEL").ok().as_deref() {
        Some("stable") => ServerChannel::Stable,
        Some("dev") => ServerChannel::Dev,
        _ if cfg!(debug_assertions) => ServerChannel::Dev,
        _ => ServerChannel::Stable,
    }
}

/// 版本串：`YYYY.M.D`（UTC），dev 追加 `-dev.H.M`；`AACODE_VERSION` 可整体覆盖。
///
/// 版本戳由 `build.rs` 生成（见 `build-support/stamp.rs`），同一个二进制报告的版本稳定。
/// 它只表示「这是哪一次构建」，**不参与兼容性判断**——那由 `protocol_version` 决定；
/// 也**不要求**与桌面端版本相等：两端各自发布、各自升级。
fn version(channel: ServerChannel) -> String {
    if let Ok(version) = std::env::var("AACODE_VERSION") {
        return version;
    }
    match channel {
        ServerChannel::Stable => env!("AACODE_BUILD_DATE").to_owned(),
        ServerChannel::Dev => {
            format!("{}-dev.{}", env!("AACODE_BUILD_DATE"), env!("AACODE_BUILD_CLOCK"))
        }
    }
}

pub fn descriptor() -> Result<ServerDescriptor, String> {
    let channel = channel();
    Ok(ServerDescriptor {
        server_id: load_or_create_server_id()?,
        label: environment_label(),
        platform: std::env::consts::OS.to_owned(),
        machine: detect_machine(),
        version: version(channel),
        channel,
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
    use super::{
        generate_id, is_wsl, machine_from_chassis, machine_from_dmi,
        pretty_hostname_from_machine_info,
    };

    #[test]
    fn chassis_type_maps_to_machine_kind() {
        assert_eq!(machine_from_chassis("10"), Some("laptop"));
        assert_eq!(machine_from_chassis("3"), Some("desktop"));
        assert_eq!(machine_from_chassis("23"), Some("server"));
        assert_eq!(machine_from_chassis("garbage"), None);
    }

    #[test]
    fn machine_info_pretty_hostname_is_parsed() {
        let text = "# comment\nPRETTY_HOSTNAME=\"Garuda Linux\"\nNAME=Garuda\n";
        assert_eq!(
            pretty_hostname_from_machine_info(text).as_deref(),
            Some("Garuda Linux")
        );
        assert_eq!(pretty_hostname_from_machine_info("NAME=x"), None);
    }

    #[test]
    fn virtualization_dmi_maps_to_cloud() {
        assert_eq!(
            machine_from_dmi("QEMU", "Standard PC", Some("3")),
            Some("cloud")
        );
        assert_eq!(
            machine_from_dmi("Lecoo", "N155A", Some("10")),
            Some("laptop")
        );
    }

    #[test]
    fn wsl_kernel_is_recognized() {
        assert!(is_wsl("5.15.90.1-microsoft-standard-WSL2"));
        assert!(!is_wsl("6.6.10-arch1-1"));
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
    Ok(aacode_config::home().join("server_token"))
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
    Ok(aacode_config::home().join("local_server.json"))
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
        // 客户端（尤其 dev）据此停掉旧实例、显示连的是哪个进程。
        pid: Some(std::process::id()),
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
