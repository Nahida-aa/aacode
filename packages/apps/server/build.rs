//! 生成编译时的版本戳（实现见 `build-support/stamp.rs`）。

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../build-support/stamp.rs"
));
