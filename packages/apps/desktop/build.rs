//! 生成编译时的版本戳（实现见 `build-support/stamp.rs`）。
//!
//! 桌面端版本与服务端版本**互相独立**：两边各自发布、各自演进，
//! 版本号只用于展示和「新旧」提示，兼容性只由 protocol_version 判定。

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../build-support/stamp.rs"
));
