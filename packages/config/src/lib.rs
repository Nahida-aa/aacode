//! 用户设置文件的定位与「保留注释」的就地修改。
//!
//! `settings.jsonc` 里可以写注释和尾逗号，所以改设置不能 `serde` 序列化后
//! 整份覆盖（用户写的注释会丢）。这里只做文本补丁：定位目标值那一段，
//! 用新值替换它，其它字节原样保留。
//!
//! 这一层不认识 provider / agent 这些业务类型（只有 `serde_json::Value`），
//! 所以 server 也能直接用，不会把 LLM provider 依赖带进来。

use std::path::{Path, PathBuf};

/// 设置文件的读写错误。文案都是「哪里错了 + 怎么修」的形状。
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("读取配置文件 {path} 失败：{source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("写入配置文件 {path} 失败：{source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("配置文件 {path} 无效：{message}")]
    Invalid { path: PathBuf, message: String },
}

/// aacode 的数据根目录：`$AACODE_HOME`，否则 `{config_dir}/aacode`。
///
/// server 与桌面端都从这里派生 settings / server_id / 引导文件 / 连接目录。
/// dev 通过 `AACODE_HOME` 指向独立目录（例如 worktree 下的 `.aacode-dev`），
/// 和正式数据彻底分开；同一个 home 只允许一个 server（见 server 的归属锁）。
pub fn home() -> PathBuf {
    if let Some(path) = std::env::var_os("AACODE_HOME") {
        return PathBuf::from(path);
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("aacode")
}

/// 默认设置文件路径：`$AACODE_SETTINGS`，否则 `{home}/settings.jsonc`。
///
/// 读哪个文件是应用自己的约定（同机 server 与桌面端必须看到同一份）。
pub fn default_path() -> PathBuf {
    if let Some(path) = std::env::var_os("AACODE_SETTINGS") {
        return PathBuf::from(path);
    }
    home().join("settings.jsonc")
}

/// 读文件并解析 JSONC（允许注释与尾逗号）。
pub fn load_jsonc(path: &Path) -> Result<serde_json::Value, ConfigError> {
    let text = read_text(path)?;
    parse(&text, path)
}

/// 解析 JSONC 文本；`path` 只用于错误信息。
pub fn parse(text: &str, path: &Path) -> Result<serde_json::Value, ConfigError> {
    jsonc_parser::parse_to_serde_value(text, &Default::default()).map_err(|error| {
        ConfigError::Invalid {
            path: path.to_path_buf(),
            message: format!("JSONC 解析失败：{error}"),
        }
    })
}

/// 写回 `section.key` 字符串字段（保留注释和其它字段）。
///
/// `section` 不存在时在根对象末尾插入整个 section；
/// section 存在但没有这个 key 时报错，不静默追加。
pub fn set_string(
    path: &Path,
    section: &str,
    key: &str,
    value: &str,
) -> Result<(), ConfigError> {
    let text = read_text(path)?;
    let patched = patch_string_in_section(&text, section, key, value).ok_or_else(|| {
        ConfigError::Invalid {
            path: path.to_path_buf(),
            message: format!("无法写回 {section}.{key}"),
        }
    })?;
    write_text(path, &patched)
}

/// 把顶层键 `key` 的 JSON 值整体替换成 `value`（保留注释与其它键）。
///
/// 键不存在时插到根对象末尾；根对象必须存在（空文件/数组不是合法的设置）。
pub fn set_json_value(
    path: &Path,
    key: &str,
    value: &serde_json::Value,
) -> Result<(), ConfigError> {
    let text = read_text(path)?;
    let patched = patch_json_value(&text, key, value).ok_or_else(|| ConfigError::Invalid {
        path: path.to_path_buf(),
        message: format!("无法写回顶层键 {key}"),
    })?;
    write_text(path, &patched)
}

fn read_text(path: &Path) -> Result<String, ConfigError> {
    std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
        path: path.to_path_buf(),
        source,
    })
}

fn write_text(path: &Path, text: &str) -> Result<(), ConfigError> {
    std::fs::write(path, text).map_err(|source| ConfigError::Write {
        path: path.to_path_buf(),
        source,
    })
}

/// 就地改写 JSONC 里某个字符串字段（`"key": "旧值"` 的旧值部分）。
///
/// 找不到 key 或值不是字符串就返回 `None`（调用方报错，不静默降级）。
fn patch_string_field(text: &str, key: &str, value: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let key_pos = text.find(&needle)?;
    let after_key = key_pos + needle.len();
    let colon = after_key + text[after_key..].find(':')?;
    let bytes = text.as_bytes();
    let mut cursor = colon + 1;
    while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'\"') {
        return None;
    }
    // cursor 指向开引号本身；从它之后找闭引号，替换「引号+值+引号」整段。
    let mut end = cursor + 1;
    while end < bytes.len() {
        match bytes[end] {
            b'\\' => end += 2,
            b'\"' => break,
            _ => end += 1,
        }
    }
    if end >= bytes.len() {
        return None;
    }
    let escaped = value.replace('\\', "\\\\").replace('\"', "\\\"");
    Some(format!("{}\"{}\"{}", &text[..cursor], escaped, &text[end + 1..]))
}

/// 找 `"section": { ... }` 的花括号范围（跳过字符串与注释里的括号）。
fn section_bounds(text: &str, section: &str) -> Option<(usize, usize)> {
    let needle = format!("\"{section}\"");
    let pos = text.find(&needle)?;
    let open = pos + needle.len() + text[pos + needle.len()..].find('{')?;
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let (mut in_str, mut escaped, mut line_comment, mut block_comment) =
        (false, false, false, false);
    let mut i = open;
    while i < bytes.len() {
        let byte = bytes[i];
        if line_comment {
            if byte == b'\n' {
                line_comment = false;
            }
            i += 1;
            continue;
        }
        if block_comment {
            if byte == b'*' && bytes.get(i + 1) == Some(&b'/') {
                block_comment = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if in_str {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'\"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match byte {
            b'\"' => in_str = true,
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                line_comment = true;
                i += 2;
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                block_comment = true;
                i += 2;
                continue;
            }
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((open, i));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// 在某个 section 内替换字符串字段；section 不存在则在根对象末尾插入。
fn patch_string_in_section(
    text: &str,
    section: &str,
    key: &str,
    value: &str,
) -> Option<String> {
    if let Some((open, close)) = section_bounds(text, section) {
        let inner = patch_string_field(&text[open + 1..close], key, value)?;
        return Some(format!("{}{}{}", &text[..open + 1], inner, &text[close..]));
    }
    let end = text.rfind('}')?;
    let prefix = &text[..end];
    let comma = if prefix.trim_end().ends_with('{') { "" } else { "," };
    let escaped = value.replace('\\', "\\\\").replace('\"', "\\\"");
    // `text[end..]` 已经以根对象的 `}` 开头，这里不能再补一个。
    Some(format!(
        "{}{}\n  \"{}\": {{\n    \"{}\": \"{}\"\n  }}\n{}",
        prefix, comma, section, key, escaped, &text[end..]
    ))
}

/// 替换根对象里 `"key"` 的值，或在末尾插入新键。
fn patch_json_value(text: &str, key: &str, value: &serde_json::Value) -> Option<String> {
    if let Some((start, end)) = top_level_value_range(text, key) {
        let rendered = render_value(value, column_of(text, start))?;
        return Some(format!("{}{}{}", &text[..start], rendered, &text[end..]));
    }
    insert_top_level_value(text, key, value)
}

/// 找根对象里 `"key"` 的值范围 `[start, end)`（跳过注释与嵌套结构）。
fn top_level_value_range(text: &str, key: &str) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut pos = skip_trivia(bytes, 0);
    if bytes.get(pos) != Some(&b'{') {
        return None;
    }
    pos += 1;
    loop {
        pos = skip_trivia(bytes, pos);
        match bytes.get(pos)? {
            b'}' => return None,
            b',' => {
                pos += 1;
                continue;
            }
            b'"' => {}
            _ => return None,
        }
        let key_end = skip_string(bytes, pos)?;
        let raw_key = &text[pos + 1..key_end - 1];
        let mut after = skip_trivia(bytes, key_end);
        if bytes.get(after) != Some(&b':') {
            return None;
        }
        after = skip_trivia(bytes, after + 1);
        let value_end = skip_value(bytes, after)?;
        if raw_key == key {
            return Some((after, value_end));
        }
        pos = value_end;
    }
}

/// 在根对象末尾插入 `"key": value`：最后一个值之后（保留尾逗号写法）。
fn insert_top_level_value(
    text: &str,
    key: &str,
    value: &serde_json::Value,
) -> Option<String> {
    let rendered = render_value(value, 2)?;
    let bytes = text.as_bytes();
    let mut pos = skip_trivia(bytes, 0);
    if bytes.get(pos) != Some(&b'{') {
        return None;
    }
    let open = pos;
    pos += 1;
    let mut insert_at = open + 1;
    let mut has_entry = false;
    let mut trailing_comma = false;
    loop {
        pos = skip_trivia(bytes, pos);
        match bytes.get(pos)? {
            b'}' => break,
            b',' => {
                trailing_comma = true;
                insert_at = pos + 1;
                pos += 1;
            }
            b'"' => {
                let key_end = skip_string(bytes, pos)?;
                let mut after = skip_trivia(bytes, key_end);
                if bytes.get(after) != Some(&b':') {
                    return None;
                }
                after = skip_trivia(bytes, after + 1);
                let value_end = skip_value(bytes, after)?;
                has_entry = true;
                trailing_comma = false;
                insert_at = value_end;
                pos = value_end;
            }
            _ => return None,
        }
    }
    let block = if !has_entry {
        format!("\n  \"{key}\": {rendered}\n")
    } else if trailing_comma {
        format!("\n  \"{key}\": {rendered}")
    } else {
        format!(",\n  \"{key}\": {rendered}")
    };
    Some(format!(
        "{}{}{}",
        &text[..insert_at],
        block,
        &text[insert_at..]
    ))
}

/// 多行 JSON 从第 2 行起按 `indent` 缩进（首行接在已有文本后面）。
fn render_value(value: &serde_json::Value, indent: usize) -> Option<String> {
    let text = serde_json::to_string_pretty(value).ok()?;
    if !text.contains('\n') {
        return Some(text);
    }
    let pad = " ".repeat(indent);
    let mut rendered = String::new();
    for (index, line) in text.lines().enumerate() {
        if index > 0 {
            rendered.push('\n');
            rendered.push_str(&pad);
        }
        rendered.push_str(line);
    }
    Some(rendered)
}

/// `pos` 所在行的缩进宽度（文件里只有 ASCII 空白，按字节算即可）。
fn column_of(text: &str, pos: usize) -> usize {
    let line_start = text[..pos].rfind('\n').map(|index| index + 1).unwrap_or(0);
    pos - line_start
}

fn skip_trivia(bytes: &[u8], mut pos: usize) -> usize {
    loop {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos + 1 < bytes.len() && bytes[pos] == b'/' && bytes[pos + 1] == b'/' {
            pos += 2;
            while pos < bytes.len() && bytes[pos] != b'\n' {
                pos += 1;
            }
            continue;
        }
        if pos + 1 < bytes.len() && bytes[pos] == b'/' && bytes[pos + 1] == b'*' {
            pos += 2;
            while pos + 1 < bytes.len() && !(bytes[pos] == b'*' && bytes[pos + 1] == b'/') {
                pos += 1;
            }
            pos = (pos + 2).min(bytes.len());
            continue;
        }
        return pos;
    }
}

/// 从字符串开引号跳过后引号，返回闭引号之后的位置。
fn skip_string(bytes: &[u8], pos: usize) -> Option<usize> {
    if bytes.get(pos) != Some(&b'"') {
        return None;
    }
    let mut i = pos + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// 跳过一个 JSON 值（字符串 / 对象 / 数组 / 字面量），返回结束位置（不含）。
fn skip_value(bytes: &[u8], pos: usize) -> Option<usize> {
    match bytes.get(pos)? {
        b'"' => skip_string(bytes, pos),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut i = pos;
            while i < bytes.len() {
                match bytes[i] {
                    b'"' => {
                        i = skip_string(bytes, i)?;
                    }
                    b'/' if bytes.get(i + 1) == Some(&b'/') => {
                        i += 2;
                        while i < bytes.len() && bytes[i] != b'\n' {
                            i += 1;
                        }
                    }
                    b'/' if bytes.get(i + 1) == Some(&b'*') => {
                        i += 2;
                        while i + 1 < bytes.len()
                            && !(bytes[i] == b'*' && bytes[i + 1] == b'/')
                        {
                            i += 1;
                        }
                        i = (i + 2).min(bytes.len());
                    }
                    b'{' | b'[' => {
                        depth += 1;
                        i += 1;
                    }
                    b'}' | b']' => {
                        depth -= 1;
                        i += 1;
                        if depth == 0 {
                            return Some(i);
                        }
                    }
                    _ => i += 1,
                }
            }
            None
        }
        _ => {
            // 数字 / true / false / null：读到分隔符为止。
            let mut i = pos;
            while i < bytes.len()
                && !matches!(bytes[i], b',' | b'}' | b']')
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b'/'
            {
                i += 1;
            }
            (i > pos).then_some(i)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{default_path, load_jsonc, set_json_value, set_string};
    use serde_json::json;

    fn temp_file(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.jsonc");
        std::fs::write(&path, content).unwrap();
        (dir, path)
    }

    /// 字符串字段就地替换：注释、其它键、格式都不变。
    #[test]
    fn set_string_keeps_comments() {
        let (_dir, path) = temp_file(
            "{\n  // 主题\n  \"theme\": {\n    \"mode\": \"dark\", // 当前\n    \"name\": \"X\"\n  }\n}\n",
        );
        set_string(&path, "theme", "mode", "light").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text,
            "{\n  // 主题\n  \"theme\": {\n    \"mode\": \"light\", // 当前\n    \"name\": \"X\"\n  }\n}\n"
        );
    }

    /// section 不存在时插到根对象末尾，而不是报错。
    #[test]
    fn set_string_inserts_missing_section() {
        let (_dir, path) = temp_file("{\n  \"proxy\": \"\"\n}\n");
        set_string(&path, "title_bar", "button_layout", "standard").unwrap();
        let value = load_jsonc(&path).unwrap();
        assert_eq!(value["title_bar"]["button_layout"], "standard");
        assert_eq!(value["proxy"], "");
    }

    /// section 存在但没有这个 key：明确报错，不静默追加。
    #[test]
    fn set_string_reports_missing_key_in_existing_section() {
        let (_dir, path) = temp_file("{\n  \"title_bar\": {}\n}\n");
        assert!(set_string(&path, "title_bar", "button_layout", "standard").is_err());
    }

    /// 顶层数组整体替换：注释与相邻键保留，旧值被完整吃掉（含嵌套括号）。
    #[test]
    fn set_json_value_replaces_array_and_keeps_comments() {
        let (_dir, path) = temp_file(
            "{\n  // agent 列表\n  \"agent_provider_instances\": [\n    { \"id\": \"old\", \"args\": [\"a\"] }\n  ],\n  \"proxy\": \"\"\n}\n",
        );
        set_json_value(
            &path,
            "agent_provider_instances",
            &json!([{ "id": "opencode", "command": "opencode", "args": ["acp"] }]),
        )
        .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("// agent 列表"), "{text}");
        let value = load_jsonc(&path).unwrap();
        assert_eq!(value["agent_provider_instances"][0]["id"], "opencode");
        assert_eq!(value["proxy"], "");
        assert_eq!(text.matches("agent_provider_instances").count(), 1);
    }

    /// 键不存在：插到根对象末尾并按需补逗号。
    #[test]
    fn set_json_value_inserts_missing_key() {
        let (_dir, path) = temp_file("{\n  \"proxy\": \"\",\n  // 结尾注释\n}\n");
        set_json_value(&path, "agent_provider_instances", &json!([])).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("// 结尾注释"), "{text}");
        assert_eq!(text.matches("agent_provider_instances").count(), 1);
        let value = load_jsonc(&path).unwrap();
        assert_eq!(value["agent_provider_instances"], json!([]));
    }

    /// 空对象也能插入（不产生多余的逗号）。
    #[test]
    fn set_json_value_inserts_into_empty_object() {
        let (_dir, path) = temp_file("{\n  // 空\n}\n");
        set_json_value(&path, "agent_provider_instances", &json!([{ "id": "a" }])).unwrap();
        let value = load_jsonc(&path).unwrap();
        assert_eq!(value["agent_provider_instances"][0]["id"], "a");
    }

    /// 字符串里的 `}` 和注释里的引号不能干扰括号匹配。
    #[test]
    fn set_json_value_ignores_braces_in_strings() {
        let (_dir, path) = temp_file(
            "{\n  // 说明：} 不是括号\n  \"note\": \"a } b\",\n  \"agent_provider_instances\": []\n}\n",
        );
        set_json_value(&path, "agent_provider_instances", &json!([{ "id": "x" }])).unwrap();
        let value = load_jsonc(&path).unwrap();
        assert_eq!(value["agent_provider_instances"][0]["id"], "x");
        assert_eq!(value["note"], "a } b");
    }

    #[test]
    fn default_path_is_overridable() {
        // 只验证形状：不设 AACODE_SETTINGS 时以 settings.jsonc 结尾。
        if std::env::var_os("AACODE_SETTINGS").is_none() {
            assert!(default_path().ends_with("aacode/settings.jsonc"));
        }
    }
}
