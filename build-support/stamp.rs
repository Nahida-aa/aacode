// 版本戳生成：由各 crate 的 build.rs `include!` 引入，生成 `YYYY.M.D` + `H.M`（UTC）。
//
// 为什么用日期而不是自增构建号：本地开发没有 CI 计数器，日期零状态、天然单调。
// 为什么全部不补零：semver 的数字段不允许前导零（`09` 非法），而 `9` 与 `9` 的
// 数值比较依然保持时间顺序，所以日期、小时、分钟都按原始数值输出。
//
// 版本号只表示「这是哪一次构建」，**不表示协议兼容性**——那由 protocol_version 决定。

fn main() {
    // 故意**不**声明 `cargo:rerun-if-changed`：一旦声明，cargo 只在这几个文件变化时
    // 才重跑本脚本，于是版本戳会停在第一次构建的时刻（出现过版本一直是 11.30 的情况）。
    // 不声明则按 cargo 默认规则——本包任何源文件变化都重跑，版本戳才跟得上构建。
    let seconds = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or(0)
        });

    let (year, month, day) = civil_from_days((seconds / 86_400) as i64);
    let clock = seconds % 86_400;
    println!("cargo:rustc-env=AACODE_BUILD_DATE={year}.{month}.{day}");
    println!(
        "cargo:rustc-env=AACODE_BUILD_CLOCK={}.{}",
        clock / 3_600,
        (clock % 3_600) / 60
    );
}

/// 自 1970-01-01 起的天数 → 公历年月日（Howard Hinnant 的 civil_from_days）。
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 { shifted } else { shifted - 146_096 } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    (year + i64::from(month <= 2), month, day)
}
