//! aacode 的通用小工具：路径约定、JSONC 文本补丁、私有文件写入。
//!
//! 这一层不认识任何业务类型（不依赖 provider / ACP / 协议），
//! 只处理「文件在哪、怎么写、怎么保留注释地改一行」。
//! 有业务含义的东西放回各自的包（settings / agents / contracts）。

pub mod fs;
pub mod jsonc;
pub mod paths;

pub use fs::{restrict_private, write_private};
pub use jsonc::{JsoncError, load_jsonc, parse, set_json_value, set_string};
pub use paths::{home, settings_path};
