//! 文件写入的小工具：原子写 + 0600。

use std::path::Path;

/// 原子写 + 0600：身份 / 凭据类文件统一走这里。
///
/// 先写同目录临时文件再 rename，崩溃时不会留下半截内容；
/// 成功后收紧权限，避免凭据被其它用户读到。
pub fn write_private(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("创建 {} 失败: {error}", parent.display()))?;
    }
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, text).map_err(|error| format!("写入 {} 失败: {error}", temp.display()))?;
    std::fs::rename(&temp, path)
        .map_err(|error| format!("重命名 {} 失败: {error}", path.display()))?;
    restrict_private(path);
    Ok(())
}

/// 把已有文件收紧到 0600（旧版本可能写成 644）。
pub fn restrict_private(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}
