//! 连接诊断（对齐 t3code `packages/client-runtime/src/connection/diagnosis.ts`）。
//!
//! 三段式：`locate` 定位失败点 → `present` 生成用户可读的诊断
//! （headline / hops / steps / facts）→ `text` 纯文本版（复制给 bug 报告）。
//!
//! 无 i18n：文案直接用中文硬编码（与 aacode 现状一致）；cause 枚举值保留英文
//! 便于与 t3code 对照。

mod diagnosis;
mod model;

pub use diagnosis::{locate, present, text, text_for_failure};
pub use model::{
    ConnectionDiagnosis, ConnectionDiagnosisHop, ConnectionHopResult, DiagnosisInput, Located,
    RelayStatus,
};
